//! Test storage and app fixtures for the server binary's library.
//!
//! The core's own `db::test_support` is `#![cfg(test)]` inside the core crate and therefore
//! invisible here, so this is the same idea for this crate: a fresh, uniquely named Postgres
//! database per test with the core history applied first and the Teams and App connect history
//! (`cloud_migrations`) second — the order the binary uses. Every helper returns `None` when `KANO_TEST_DATABASE_URL` (default
//! `postgres://postgres:test@127.0.0.1:55432/postgres`) is unreachable, so a machine without
//! Postgres still runs the pure-logic tests.

use std::sync::Arc;

use kano_proxy_core::auth::session::SessionUser;
use kano_proxy_core::db::users::UserRow;
use kano_proxy_core::ids::now_iso;
use kano_proxy_core::upstream::{MockTransport, UpstreamTransport};
use kano_proxy_core::{AppState, CoreConfig};
use rand::RngCore;
use sqlx::PgPool;

pub const TEST_APP_URL: &str = "https://app.example.com";
const TEST_TOKEN_KEY: &str = "AAECAwQFBgcICQoLDA0ODxAREhMUFRYXGBkaGxwdHh8=";
/// Inside `kano_test_` so one cleanup pattern covers both crates' leftovers; the core's own
/// sweep reads no creation time after it and so never drops one of these.
const DATABASE_PREFIX: &str = "kano_test_server_";

fn admin_url() -> String {
    std::env::var("KANO_TEST_DATABASE_URL").unwrap_or_else(|_| "postgres://postgres:test@127.0.0.1:55432/postgres".to_string())
}

pub fn skip_without_db() {
    eprintln!("skipping: no test database at KANO_TEST_DATABASE_URL");
}

/// A pool on a fresh database with the core migrations, then this crate's migrations, applied.
pub async fn test_pool() -> Option<PgPool> {
    pool_at(kano_proxy_core::db::CORE_MIGRATIONS, crate::migrations::SERVER_MIGRATIONS).await
}

/// A fresh database at a chosen point of both histories — what an upgrade test starts from.
/// An empty `server_migrations` leaves out that history's table too, as on an instance that
/// has only ever run the core.
pub async fn pool_at(
    core_migrations: &[kano_proxy_core::db::Migration],
    server_migrations: &[kano_proxy_core::db::Migration],
) -> Option<PgPool> {
    let admin = sqlx::postgres::PgPoolOptions::new()
        .max_connections(2)
        .acquire_timeout(std::time::Duration::from_secs(2))
        .connect(&admin_url())
        .await
        .ok()?;
    sweep_stale_test_databases(&admin).await;
    let mut bytes = [0u8; 8];
    rand::thread_rng().fill_bytes(&mut bytes);
    // The name carries its creation time, so a later run can drop what this one leaves behind
    // without touching a database another live run is still using.
    let name = format!("{DATABASE_PREFIX}{}_{}", kano_proxy_core::app::now_ms() / 1000, hex::encode(bytes));
    sqlx::query(&format!("CREATE DATABASE {name}")).execute(&admin).await.expect("create test database");
    admin.close().await;

    let base = admin_url();
    let (head, _) = base.rsplit_once('/').expect("database url has a path");
    let pool = kano_proxy_core::db::connect(&format!("{head}/{name}")).await.expect("connect to the fresh test database");
    kano_proxy_core::db::migrate(&pool, kano_proxy_core::db::CORE_MIGRATIONS_TABLE, core_migrations)
        .await
        .expect("core migrations apply");
    if !server_migrations.is_empty() {
        kano_proxy_core::db::migrate(&pool, crate::migrations::SERVER_MIGRATIONS_TABLE, server_migrations)
            .await
            .expect("server migrations apply");
    }
    Some(pool)
}

/// Drops the test databases earlier runs left behind: a test never drops its own, since its
/// pool lives until the test ends. A database is stale ten minutes after its creation time; a
/// name without one is not this helper's to drop, since a run on older code may be about to
/// connect to it.
async fn sweep_stale_test_databases(admin: &PgPool) {
    let cutoff = kano_proxy_core::app::now_ms() / 1000 - 10 * 60;
    let Ok(names) = sqlx::query_scalar::<_, String>("SELECT datname FROM pg_database WHERE starts_with(datname, $1)")
        .bind(DATABASE_PREFIX)
        .fetch_all(admin)
        .await
    else {
        return;
    };
    for name in names {
        let created = name.strip_prefix(DATABASE_PREFIX).and_then(|rest| rest.split_once('_')).map(|(secs, _)| secs.parse::<i64>());
        if matches!(created, Some(Ok(secs)) if secs < cutoff) {
            let _ = sqlx::query(&format!("DROP DATABASE IF EXISTS {name} WITH (FORCE)")).execute(admin).await;
        }
    }
}

/// A user with a fixed id (`'a'`, `'owner'`, …), so fixtures read the same in every test.
pub async fn seed_user(pool: &PgPool, id: &str) -> UserRow {
    seed_named_user(pool, id, &format!("{id}@example.test"), None).await
}

/// A user who has accepted the usage notice the test states ask for (no terms date), so
/// session routes answer them.
pub async fn seed_named_user(pool: &PgPool, id: &str, email: &str, name: Option<&str>) -> UserRow {
    insert_user_row(pool, id, email, name).await;
    kano_proxy_core::db::users::accept_notice(pool, id, kano_proxy_core::auth::notice::USAGE_NOTICE_DATE)
        .await
        .expect("accept the notice");
    kano_proxy_core::db::users::find_user_by_id(pool, id).await.expect("read back").expect("row exists")
}

/// A user who has not accepted the usage notice. Only the baseline columns are written and
/// nothing is read back through `UserRow`, so this also seeds a schema older than the build.
pub async fn seed_user_without_notice(pool: &PgPool, id: &str) {
    insert_user_row(pool, id, &format!("{id}@example.test"), None).await;
}

async fn insert_user_row(pool: &PgPool, id: &str, email: &str, name: Option<&str>) {
    let ts = now_iso();
    sqlx::query(
        "INSERT INTO users (id, google_sub, email, name, created_at, updated_at) VALUES ($1, $2, $3, $4, $5, $5)
         ON CONFLICT (id) DO UPDATE SET email = excluded.email, name = excluded.name",
    )
    .bind(id)
    .bind(format!("sub-{id}"))
    .bind(email)
    .bind(name)
    .bind(&ts)
    .execute(pool)
    .await
    .expect("insert user");
}

/// An `upstream_accounts` row with a fixed id; the payload is never decrypted by this crate's code.
pub async fn seed_account(pool: &PgPool, id: &str, user_id: &str, provider: &str, label: &str, priority: i32, created_at: &str) {
    sqlx::query(
        "INSERT INTO upstream_accounts (id, user_id, provider, label, priority, encrypted_payload, created_at, updated_at)
         VALUES ($1, $2, $3, $4, $5, 'not-a-real-credential', $6, $6)",
    )
    .bind(id)
    .bind(user_id)
    .bind(provider)
    .bind(label)
    .bind(priority)
    .bind(created_at)
    .execute(pool)
    .await
    .expect("insert account");
}

/// A custom endpoint: its `custom_providers` row and its one account row, whose `provider` is
/// the slug. The base URL is a placeholder nothing ever dials.
pub async fn seed_endpoint(pool: &PgPool, account_id: &str, user_id: &str, slug: &str, name: &str) {
    sqlx::query(
        "INSERT INTO custom_providers (id, user_id, slug, name, format, base_url, created_at, updated_at)
         VALUES ($1, $2, $3, $4, 'openai', 'https://endpoint.example.test/v1', '2026-01-01T00:00:00.000Z', '2026-01-01T00:00:00.000Z')",
    )
    .bind(format!("cp_{account_id}"))
    .bind(user_id)
    .bind(slug)
    .bind(name)
    .execute(pool)
    .await
    .expect("insert custom provider");
    seed_account(pool, account_id, user_id, slug, name, 0, "2026-01-01T00:00:00.000Z").await;
}

/// A CLI provider row and its internal account row, named after its slug.
pub async fn seed_cli_provider(pool: &PgPool, account_id: &str, user_id: &str, slug: &str) {
    sqlx::query(
        "INSERT INTO cli_providers (id, user_id, slug, name, format, created_at, updated_at)
         VALUES ($1, $2, $3, $3, 'openai', '2026-01-01T00:00:00.000Z', '2026-01-01T00:00:00.000Z')",
    )
    .bind(format!("cli_{account_id}"))
    .bind(user_id)
    .bind(slug)
    .execute(pool)
    .await
    .expect("insert cli provider");
    seed_account(pool, account_id, user_id, slug, slug, 0, "2026-01-01T00:00:00.000Z").await;
}

fn test_config() -> CoreConfig {
    CoreConfig {
        listen_addr: "127.0.0.1:0".parse().expect("valid addr"),
        database_url: "postgres://unused".into(),
        web_dist_dir: None,
        app_url: TEST_APP_URL.into(),
        google_redirect_uri: "https://api.example.com/api/auth/callback".into(),
        google_client_id: None,
        google_client_secret: None,
        session_secret: Some("test-session-secret-not-real".into()),
        token_encryption_key: Some(TEST_TOKEN_KEY.into()),
        cli_token_secret: None,
        claude_code_oauth_client_id: None,
        codex_oauth_client_id: None,
        grok_oauth_client_id: None,
        opencode_oauth_client_id: None,
        antigravity_oauth_client_id: None,
        antigravity_oauth_client_secret: None,
        antigravity_client_version: None,
        antigravity_client_build: None,
        antigravity_hub_version: None,
        request_log_retention_days: 90,
        upstream_first_byte_timeout_ms: 180_000,
        github_repo: None,
        github_token: None,
    }
}

/// An [`AppState`] whose only upstream is `transport` — no test reaches a provider.
pub fn test_state(pool: PgPool, transport: Arc<dyn UpstreamTransport>) -> AppState {
    AppState::builder(test_config(), pool).transport(transport).build()
}

pub fn mock_state(pool: PgPool) -> (AppState, Arc<MockTransport>) {
    let transport = MockTransport::new();
    (test_state(pool, transport.clone()), transport)
}

/// A mock-transport [`AppState`] with the team pool extension composed in, as the binary does.
pub fn team_pool_state(pool: PgPool) -> AppState {
    AppState::builder(test_config(), pool)
        .transport(MockTransport::new())
        .pool_extension(Some(Arc::new(crate::teams::pool::TeamPoolExtension::new())))
        .build()
}

/// The session a test route sees: inserted into the request extensions, which is where the
/// core's `SessionUser` extractor looks first (no cookie signing needed).
pub fn session_for(user: &UserRow) -> SessionUser {
    SessionUser { user: user.clone() }
}
