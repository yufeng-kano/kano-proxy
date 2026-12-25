//! Postgres pool, migration runner and per-table query modules. Histories stay separate: the
//! core records in `core_migrations`, the composing binary in its own table, and the core
//! always applies first (docs/rust-server.md § Storage).

pub mod accounts;
pub mod cli;
pub mod custom_providers;
pub mod keys;
pub mod mcp_connector_use;
pub mod model_groups;
pub mod oauth_states;
pub mod provider_settings;
pub mod request_logs;
pub mod sessions;
pub mod test_support;
pub mod users;

pub use accounts::AccountRow;
pub use cli::CliProviderRow;
pub use custom_providers::CustomProviderRow;

use sqlx::postgres::PgPoolOptions;
use sqlx::{PgPool, Row};

/// One embedded SQL file, applied once inside a transaction and recorded by name.
#[derive(Debug, Clone, Copy)]
pub struct Migration {
    pub name: &'static str,
    pub sql: &'static str,
}

pub const CORE_MIGRATIONS_TABLE: &str = "core_migrations";

pub const CORE_MIGRATIONS: &[Migration] = &[
    Migration { name: "0001_core_baseline", sql: include_str!("../../migrations/0001_core_baseline.sql") },
    Migration {
        name: "0002_cli_devices_delete_on_revoke",
        sql: include_str!("../../migrations/0002_cli_devices_delete_on_revoke.sql"),
    },
    Migration { name: "0003_api_keys_device", sql: include_str!("../../migrations/0003_api_keys_device.sql") },
    Migration { name: "0004_scoped_bench", sql: include_str!("../../migrations/0004_scoped_bench.sql") },
    Migration {
        name: "0005_account_allow_credits",
        sql: include_str!("../../migrations/0005_account_allow_credits.sql"),
    },
    Migration { name: "0006_usage_notice", sql: include_str!("../../migrations/0006_usage_notice.sql") },
    Migration {
        name: "0007_provider_request_edits",
        sql: include_str!("../../migrations/0007_provider_request_edits.sql"),
    },
    Migration {
        name: "0008_account_request_edits",
        sql: include_str!("../../migrations/0008_account_request_edits.sql"),
    },
    Migration { name: "0009_sign_in_state", sql: include_str!("../../migrations/0009_sign_in_state.sql") },
    Migration { name: "0010_account_cache_ttl", sql: include_str!("../../migrations/0010_account_cache_ttl.sql") },
    Migration { name: "0011_account_request_body", sql: include_str!("../../migrations/0011_account_request_body.sql") },
    Migration {
        name: "0012_custom_count_tokens_mode",
        sql: include_str!("../../migrations/0012_custom_count_tokens_mode.sql"),
    },
    Migration { name: "0013_group_mcp_account", sql: include_str!("../../migrations/0013_group_mcp_account.sql") },
    Migration {
        name: "0014_launch_keys_and_connector_use",
        sql: include_str!("../../migrations/0014_launch_keys_and_connector_use.sql"),
    },
    Migration { name: "0015_opencode_go_slug", sql: include_str!("../../migrations/0015_opencode_go_slug.sql") },
    Migration { name: "0016_group_launch_settings", sql: include_str!("../../migrations/0016_group_launch_settings.sql") },
];

pub async fn connect(database_url: &str) -> Result<PgPool, sqlx::Error> {
    PgPoolOptions::new().max_connections(16).connect(database_url).await
}

fn valid_table_name(name: &str) -> bool {
    !name.is_empty()
        && name.chars().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_')
        && !name.starts_with(|c: char| c.is_ascii_digit())
}

/// Applies every migration not yet recorded in `table`, in order. Returns the names applied.
pub async fn migrate(
    pool: &PgPool,
    table: &str,
    migrations: &[Migration],
) -> anyhow::Result<Vec<&'static str>> {
    anyhow::ensure!(valid_table_name(table), "invalid migration table name {table:?}");
    sqlx::query(&format!(
        "CREATE TABLE IF NOT EXISTS {table} (name TEXT PRIMARY KEY, applied_at TIMESTAMPTZ NOT NULL DEFAULT now())"
    ))
    .execute(pool)
    .await?;
    let applied: Vec<String> = sqlx::query(&format!("SELECT name FROM {table}"))
        .fetch_all(pool)
        .await?
        .into_iter()
        .map(|r| r.get::<String, _>("name"))
        .collect();
    let mut done = Vec::new();
    for m in migrations {
        if applied.iter().any(|a| a == m.name) {
            continue;
        }
        let mut tx = pool.begin().await?;
        sqlx::raw_sql(m.sql).execute(&mut *tx).await?;
        sqlx::query(&format!("INSERT INTO {table} (name) VALUES ($1)"))
            .bind(m.name)
            .execute(&mut *tx)
            .await?;
        tx.commit().await?;
        tracing::info!(migration = m.name, table, "applied");
        done.push(m.name);
    }
    Ok(done)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::db::test_support::{insert_user_without_notice, skip_without_db, test_pool_at};

    /// A fresh-database run proves nothing about a deployed one: start from the 0001 schema
    /// with a live device, a revoked one and a provider the revoked one registered, upgrade,
    /// and check only the revoked row went.
    #[tokio::test]
    async fn upgrading_to_0002_drops_revoked_devices_and_keeps_the_rest() {
        let Some(pool) = test_pool_at(&CORE_MIGRATIONS[..1]).await else { return skip_without_db() };
        let user = insert_user_without_notice(&pool, "upgrade@example.com").await;
        sqlx::query(
            "INSERT INTO cli_devices (id, user_id, name, refresh_token_hash, created_at, revoked_at) VALUES
               ('clidev_live', $1, 'live', 'h1', '2026-09-01T00:00:00.000Z', NULL),
               ('clidev_gone', $1, 'gone', 'h2', '2026-09-02T00:00:00.000Z', '2026-09-03T00:00:00.000Z')",
        )
        .bind(&user.id)
        .execute(&pool)
        .await
        .expect("existing devices");
        sqlx::query(
            "INSERT INTO cli_providers (id, user_id, device_id, slug, name, format, sort_order, created_at, updated_at)
             VALUES ('cliprov_1', $1, 'clidev_gone', 'box', 'Box', 'openai', 1, 'x', 'x')",
        )
        .bind(&user.id)
        .execute(&pool)
        .await
        .expect("existing provider");

        let applied = migrate(&pool, CORE_MIGRATIONS_TABLE, CORE_MIGRATIONS).await.expect("upgrade");
        assert_eq!(
            applied,
            [
                "0002_cli_devices_delete_on_revoke",
                "0003_api_keys_device",
                "0004_scoped_bench",
                "0005_account_allow_credits",
                "0006_usage_notice",
                "0007_provider_request_edits",
                "0008_account_request_edits",
                "0009_sign_in_state",
                "0010_account_cache_ttl",
                "0011_account_request_body",
                "0012_custom_count_tokens_mode",
                "0013_group_mcp_account",
                "0014_launch_keys_and_connector_use",
                "0015_opencode_go_slug",
                "0016_group_launch_settings",
            ]
        );
        let ids: Vec<String> = sqlx::query_scalar("SELECT id FROM cli_devices").fetch_all(&pool).await.unwrap();
        assert_eq!(ids, ["clidev_live"]);
        let live = crate::db::cli::get_cli_device(&pool, "clidev_live").await.unwrap().expect("the row type reads");
        assert_eq!((live.name.as_str(), live.user_id.as_str()), ("live", user.id.as_str()));
        let providers: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM cli_providers").fetch_one(&pool).await.unwrap();
        assert_eq!(providers, 1, "a provider outlives its revoked device");
        // The user cascade still reaches the surviving device.
        sqlx::query("DELETE FROM users WHERE id = $1").bind(&user.id).execute(&pool).await.unwrap();
        let left: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM cli_devices").fetch_one(&pool).await.unwrap();
        assert_eq!(left, 0);
        assert!(migrate(&pool, CORE_MIGRATIONS_TABLE, CORE_MIGRATIONS).await.unwrap().is_empty(), "a restart applies nothing");
    }

    /// Upgrading a deployed 0002 schema: existing keys keep every column and read as
    /// web-created (`device_id` NULL), the new foreign key validates, a device deletion reaches
    /// only the keys it minted, and nothing is pending afterwards.
    #[tokio::test]
    async fn upgrading_to_0003_keeps_existing_keys_and_adds_the_device_link() {
        let Some(pool) = test_pool_at(&CORE_MIGRATIONS[..2]).await else { return skip_without_db() };
        let user = insert_user_without_notice(&pool, "upgrade3@example.com").await;
        sqlx::query(
            "INSERT INTO api_keys (id, user_id, name, key_prefix, key_hash, created_at, spend_limit, spend_limit_interval, spend_limit_include_oauth)
             VALUES ('key_old', $1, 'Production', 'sk-kano-proxy-abcdef', 'hash_old', '2026-09-01T00:00:00.000Z', 12.5, 'weekly', 0)",
        )
        .bind(&user.id)
        .execute(&pool)
        .await
        .expect("existing key");
        sqlx::query(
            "INSERT INTO cli_devices (id, user_id, name, refresh_token_hash, created_at)
             VALUES ('clidev_a', $1, 'a', 'h1', '2026-09-01T00:00:00.000Z')",
        )
        .bind(&user.id)
        .execute(&pool)
        .await
        .expect("existing device");

        let applied = migrate(&pool, CORE_MIGRATIONS_TABLE, CORE_MIGRATIONS).await.expect("upgrade");
        assert_eq!(
            applied,
            [
                "0003_api_keys_device",
                "0004_scoped_bench",
                "0005_account_allow_credits",
                "0006_usage_notice",
                "0007_provider_request_edits",
                "0008_account_request_edits",
                "0009_sign_in_state",
                "0010_account_cache_ttl",
                "0011_account_request_body",
                "0012_custom_count_tokens_mode",
                "0013_group_mcp_account",
                "0014_launch_keys_and_connector_use",
                "0015_opencode_go_slug",
                "0016_group_launch_settings",
            ]
        );
        let old = crate::db::keys::list_keys(&pool, &user.id).await.unwrap();
        assert_eq!(old.len(), 1);
        assert_eq!((old[0].name.as_str(), old[0].spend_limit, old[0].spend_limit_interval.as_str()), ("Production", Some(12.5), "weekly"));
        assert_eq!(old[0].device_id, None);

        let minted = crate::db::keys::create_key_for_device(&pool, &user.id, Some("clidev_a"), "agent@a", None).await.unwrap();
        assert!(sqlx::query("UPDATE api_keys SET device_id = 'clidev_missing' WHERE id = $1")
            .bind(&minted.row.id)
            .execute(&pool)
            .await
            .is_err(), "the foreign key validates");
        sqlx::query("DELETE FROM cli_devices WHERE id = 'clidev_a'").execute(&pool).await.unwrap();
        let left: Vec<String> = sqlx::query_scalar("SELECT id FROM api_keys WHERE user_id = $1").bind(&user.id).fetch_all(&pool).await.unwrap();
        assert_eq!(left, ["key_old"], "only the minted key followed its device");
        assert!(migrate(&pool, CORE_MIGRATIONS_TABLE, CORE_MIGRATIONS).await.unwrap().is_empty(), "a restart applies nothing");
    }

    /// Upgrading a deployed 0003 schema: an account that is benched and carries a usage
    /// snapshot keeps both, reads back through `AccountRow` with no scoped bench, takes a
    /// scoped bench afterwards, and the user cascade still reaches it.
    #[tokio::test]
    async fn upgrading_to_0004_keeps_existing_benches_and_adds_scoped_ones() {
        let Some(pool) = test_pool_at(&CORE_MIGRATIONS[..3]).await else { return skip_without_db() };
        let user = insert_user_without_notice(&pool, "upgrade4@example.com").await;
        sqlx::query(
            "INSERT INTO upstream_accounts (id, user_id, provider, label, priority, encrypted_payload,
                                            usage_snapshot_json, bench_until, bench_reason, created_at, updated_at)
             VALUES ('acc_old', $1, 'antigravity', 'old', 1, 'blob', '{\"windows\":[]}',
                     '2030-01-01T00:00:00.000Z', '429', 'x', 'x')",
        )
        .bind(&user.id)
        .execute(&pool)
        .await
        .expect("existing account");

        let applied = migrate(&pool, CORE_MIGRATIONS_TABLE, CORE_MIGRATIONS).await.expect("upgrade");
        assert_eq!(
            applied,
            [
                "0004_scoped_bench",
                "0005_account_allow_credits",
                "0006_usage_notice",
                "0007_provider_request_edits",
                "0008_account_request_edits",
                "0009_sign_in_state",
                "0010_account_cache_ttl",
                "0011_account_request_body",
                "0012_custom_count_tokens_mode",
                "0013_group_mcp_account",
                "0014_launch_keys_and_connector_use",
                "0015_opencode_go_slug",
                "0016_group_launch_settings",
            ]
        );
        let row = crate::db::accounts::get_account(&pool, &user.id, "acc_old").await.unwrap().expect("the row type reads");
        assert_eq!((row.bench_until.as_deref(), row.bench_reason.as_deref()), (Some("2030-01-01T00:00:00.000Z"), Some("429")));
        assert_eq!(row.usage_snapshot_json.as_deref(), Some("{\"windows\":[]}"));
        assert_eq!(row.bench_scopes_json, None);

        crate::pool::bench::mark_scope_benched(&pool, &user.id, "antigravity", "acc_old", "Argon", 60_000, "429", 0).await.unwrap();
        let row = crate::db::accounts::get_account(&pool, &user.id, "acc_old").await.unwrap().unwrap();
        assert!(row.bench_scopes_json.is_some());
        sqlx::query("DELETE FROM users WHERE id = $1").bind(&user.id).execute(&pool).await.unwrap();
        let left: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM upstream_accounts").fetch_one(&pool).await.unwrap();
        assert_eq!(left, 0);
        assert!(migrate(&pool, CORE_MIGRATIONS_TABLE, CORE_MIGRATIONS).await.unwrap().is_empty(), "a restart applies nothing");
    }

    /// Upgrading a deployed 0004 schema: an existing codex account with a label, stored facts,
    /// a usage snapshot and a scoped bench keeps all of them, reads back opted out of credit
    /// spillover, can opt in afterwards, and the user cascade still reaches it.
    #[tokio::test]
    async fn upgrading_to_0005_keeps_existing_accounts_opted_out_of_credit_spillover() {
        let Some(pool) = test_pool_at(&CORE_MIGRATIONS[..4]).await else { return skip_without_db() };
        let user = insert_user_without_notice(&pool, "upgrade5@example.com").await;
        sqlx::query(
            "INSERT INTO upstream_accounts (id, user_id, provider, label, custom_label, priority, encrypted_payload,
                                            account_meta_json, usage_snapshot_json, bench_scopes_json, created_at, updated_at)
             VALUES ('acc_old', $1, 'codex', 'old', 'Mine', 3, 'blob',
                     '{\"credits\":{\"has_credits\":true,\"unlimited\":false,\"balance\":\"9\"}}', '{\"windows\":[]}',
                     '{\"x\":{\"until\":\"2030-01-01T00:00:00.000Z\",\"reason\":\"429\"}}', 'x', 'x')",
        )
        .bind(&user.id)
        .execute(&pool)
        .await
        .expect("existing account");

        let applied = migrate(&pool, CORE_MIGRATIONS_TABLE, CORE_MIGRATIONS).await.expect("upgrade");
        assert_eq!(
            applied,
            ["0005_account_allow_credits", "0006_usage_notice", "0007_provider_request_edits", "0008_account_request_edits", "0009_sign_in_state", "0010_account_cache_ttl", "0011_account_request_body", "0012_custom_count_tokens_mode", "0013_group_mcp_account", "0014_launch_keys_and_connector_use", "0015_opencode_go_slug", "0016_group_launch_settings"]
        );
        let row = crate::db::accounts::get_account(&pool, &user.id, "acc_old").await.unwrap().expect("the row type reads");
        assert!(!row.allow_credits, "existing accounts never start spending credits");
        assert_eq!((row.custom_label.as_deref(), row.priority), (Some("Mine"), 3));
        assert!(row.account_meta_json.is_some() && row.usage_snapshot_json.is_some() && row.bench_scopes_json.is_some());

        let opt_in = crate::db::accounts::AccountSettingsUpdate { allow_credits: Some(true), ..Default::default() };
        let stored = crate::db::accounts::update_account_settings(&pool, &user.id, "acc_old", Some("codex"), opt_in)
            .await
            .unwrap()
            .expect("own row");
        assert_eq!((stored.custom_label.as_deref(), stored.allow_credits), (Some("Mine"), true));
        sqlx::query("DELETE FROM users WHERE id = $1").bind(&user.id).execute(&pool).await.unwrap();
        let left: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM upstream_accounts").fetch_one(&pool).await.unwrap();
        assert_eq!(left, 0);
        assert!(migrate(&pool, CORE_MIGRATIONS_TABLE, CORE_MIGRATIONS).await.unwrap().is_empty(), "a restart applies nothing");
    }

    /// Upgrading a deployed 0005 schema: an existing user and their session keep every column
    /// and read as never having accepted the notice, so the gate asks them at the next sign-in;
    /// an acceptance then lands in both places, and the user cascade reaches the history row.
    #[tokio::test]
    async fn upgrading_to_0006_leaves_existing_users_to_accept_the_notice() {
        let Some(pool) = test_pool_at(&CORE_MIGRATIONS[..5]).await else { return skip_without_db() };
        let user = insert_user_without_notice(&pool, "upgrade6@example.com").await;
        let session = crate::db::sessions::insert_session(&pool, &user.id, "2030-01-01T00:00:00.000Z").await.expect("existing session");

        let applied = migrate(&pool, CORE_MIGRATIONS_TABLE, CORE_MIGRATIONS).await.expect("upgrade");
        assert_eq!(applied, ["0006_usage_notice", "0007_provider_request_edits", "0008_account_request_edits", "0009_sign_in_state", "0010_account_cache_ttl", "0011_account_request_body", "0012_custom_count_tokens_mode", "0013_group_mcp_account", "0014_launch_keys_and_connector_use", "0015_opencode_go_slug", "0016_group_launch_settings"]);
        let row = crate::db::users::find_user_by_id(&pool, &user.id).await.unwrap().expect("the row type reads");
        assert_eq!((row.email.as_str(), row.created_at.as_str()), ("upgrade6@example.com", user.created_at.as_str()));
        assert_eq!((row.notice_version, row.notice_accepted_at), (None, None), "nobody has accepted yet");
        assert!(crate::db::sessions::get_session(&pool, &session).await.unwrap().is_some(), "sessions survive the upgrade");

        let accepted_at = crate::db::users::accept_notice(&pool, &user.id, "2026-11-02").await.unwrap();
        let row = crate::db::users::find_user_by_id(&pool, &user.id).await.unwrap().unwrap();
        assert_eq!((row.notice_version.as_deref(), row.notice_accepted_at.as_deref()), (Some("2026-11-02"), Some(accepted_at.as_str())));
        sqlx::query("DELETE FROM users WHERE id = $1").bind(&user.id).execute(&pool).await.unwrap();
        let left: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM notice_acceptances").fetch_one(&pool).await.unwrap();
        assert_eq!(left, 0);
        assert!(migrate(&pool, CORE_MIGRATIONS_TABLE, CORE_MIGRATIONS).await.unwrap().is_empty(), "a restart applies nothing");
    }

    /// Upgrading a deployed 0006 schema: an existing settings row keeps its strategy and gains
    /// both request-edit columns off, which 0008 then copies off to the accounts, and the user
    /// cascade still reaches the row.
    #[tokio::test]
    async fn upgrading_to_0007_keeps_existing_provider_settings_with_both_switches_off() {
        let Some(pool) = test_pool_at(&CORE_MIGRATIONS[..6]).await else { return skip_without_db() };
        let user = insert_user_without_notice(&pool, "upgrade7@example.com").await;
        sqlx::query(
            "INSERT INTO provider_settings (user_id, provider, strategy, updated_at)
             VALUES ($1, 'codex', 'ordered', '2026-11-01T00:00:00.000Z'), ($1, 'my-endpoint', 'ordered', '2026-11-01T00:00:00.000Z')",
        )
        .bind(&user.id)
        .execute(&pool)
        .await
        .expect("existing settings");

        let applied = migrate(&pool, CORE_MIGRATIONS_TABLE, CORE_MIGRATIONS).await.expect("upgrade");
        assert_eq!(applied, ["0007_provider_request_edits", "0008_account_request_edits", "0009_sign_in_state", "0010_account_cache_ttl", "0011_account_request_body", "0012_custom_count_tokens_mode", "0013_group_mcp_account", "0014_launch_keys_and_connector_use", "0015_opencode_go_slug", "0016_group_launch_settings"]);
        let rows: Vec<(String, String, bool, bool)> = sqlx::query_as(
            "SELECT provider, strategy, strip_fast_mode, strip_claude_code_line FROM provider_settings
             WHERE user_id = $1 ORDER BY provider",
        )
        .bind(&user.id)
        .fetch_all(&pool)
        .await
        .unwrap();
        assert_eq!(
            rows,
            [("codex".into(), "ordered".into(), false, false), ("my-endpoint".into(), "ordered".into(), false, false)]
        );
        assert_eq!(crate::db::provider_settings::get_provider_strategy(&pool, &user.id, "codex").await.unwrap(), "ordered");
        sqlx::query("DELETE FROM users WHERE id = $1").bind(&user.id).execute(&pool).await.unwrap();
        let left: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM provider_settings").fetch_one(&pool).await.unwrap();
        assert_eq!(left, 0);
        assert!(migrate(&pool, CORE_MIGRATIONS_TABLE, CORE_MIGRATIONS).await.unwrap().is_empty(), "a restart applies nothing");
    }

    /// Upgrading a deployed 0007 schema: each user's per-provider switches land on every account
    /// they own under that provider (builtin and custom alike), nobody else's accounts and no
    /// other provider's change, an account added afterwards starts off, each account is then
    /// written on its own, and the user cascade still reaches the rows.
    #[tokio::test]
    async fn upgrading_to_0008_copies_each_providers_switches_onto_its_accounts() {
        let Some(pool) = test_pool_at(&CORE_MIGRATIONS[..7]).await else { return skip_without_db() };
        let user = insert_user_without_notice(&pool, "upgrade8@example.com").await;
        let other = insert_user_without_notice(&pool, "upgrade8-other@example.com").await;
        sqlx::query(
            "INSERT INTO upstream_accounts (id, user_id, provider, label, custom_label, priority, encrypted_payload,
                                            allow_credits, created_at, updated_at)
             VALUES ('acc_cc1', $1, 'claude-code', 'a', 'Work', 2, 'blob', FALSE, 'x', 'x'),
                    ('acc_cc2', $1, 'claude-code', 'b', NULL, 1, 'blob', FALSE, 'x', 'x'),
                    ('acc_codex', $1, 'codex', 'c', NULL, 1, 'blob', TRUE, 'x', 'x'),
                    ('acc_gw', $1, 'my-endpoint', 'gw', NULL, 1, 'blob', FALSE, 'x', 'x'),
                    ('acc_other', $2, 'claude-code', 'o', NULL, 1, 'blob', FALSE, 'x', 'x')",
        )
        .bind(&user.id)
        .bind(&other.id)
        .execute(&pool)
        .await
        .expect("existing accounts");
        sqlx::query(
            "INSERT INTO provider_settings (user_id, provider, strategy, strip_fast_mode, strip_claude_code_line, updated_at)
             VALUES ($1, 'claude-code', 'ordered', TRUE, FALSE, 'x'),
                    ($1, 'my-endpoint', 'ordered', FALSE, TRUE, 'x'),
                    ($1, 'codex', 'ordered', FALSE, FALSE, 'x')",
        )
        .bind(&user.id)
        .execute(&pool)
        .await
        .expect("existing switches");

        let applied = migrate(&pool, CORE_MIGRATIONS_TABLE, CORE_MIGRATIONS).await.expect("upgrade");
        assert_eq!(applied, ["0008_account_request_edits", "0009_sign_in_state", "0010_account_cache_ttl", "0011_account_request_body", "0012_custom_count_tokens_mode", "0013_group_mcp_account", "0014_launch_keys_and_connector_use", "0015_opencode_go_slug", "0016_group_launch_settings"]);
        let switches = |row: &crate::db::AccountRow| (row.id.clone(), row.strip_fast_mode, row.strip_claude_code_line);
        let mut mine = Vec::new();
        for provider in ["claude-code", "codex", "my-endpoint"] {
            mine.extend(crate::db::accounts::list_accounts(&pool, &user.id, provider).await.unwrap());
        }
        assert_eq!(
            mine.iter().map(switches).collect::<Vec<_>>(),
            [
                ("acc_cc1".to_string(), true, false),
                ("acc_cc2".to_string(), true, false),
                ("acc_codex".to_string(), false, false),
                ("acc_gw".to_string(), false, true),
            ]
        );
        let cc1 = &mine[0];
        assert_eq!((cc1.custom_label.as_deref(), cc1.priority, cc1.updated_at.as_str()), (Some("Work"), 2, "x"), "nothing else moves");
        assert!(mine[2].allow_credits);
        let theirs = crate::db::accounts::get_account(&pool, &other.id, "acc_other").await.unwrap().expect("the row type reads");
        assert_eq!(switches(&theirs), ("acc_other".to_string(), false, false), "another user's account keeps its own");

        let added = crate::db::test_support::insert_account(&pool, &user.id, "claude-code", &Default::default()).await;
        assert!(!added.strip_fast_mode && !added.strip_claude_code_line, "a new account starts off");
        let line_only = crate::db::accounts::AccountSettingsUpdate {
            strip_fast_mode: Some(false),
            strip_claude_code_line: Some(true),
            ..Default::default()
        };
        crate::db::accounts::update_account_settings(&pool, &user.id, "acc_cc2", Some("claude-code"), line_only).await.unwrap();
        let cc1 = crate::db::accounts::get_account(&pool, &user.id, "acc_cc1").await.unwrap().unwrap();
        assert_eq!(switches(&cc1), ("acc_cc1".to_string(), true, false), "the other account in the pool keeps its own");
        sqlx::query("DELETE FROM users WHERE id = $1").bind(&user.id).execute(&pool).await.unwrap();
        let left: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM upstream_accounts").fetch_one(&pool).await.unwrap();
        assert_eq!(left, 1, "only the other user's account is left");
        assert!(migrate(&pool, CORE_MIGRATIONS_TABLE, CORE_MIGRATIONS).await.unwrap().is_empty(), "a restart applies nothing");
    }

    /// Upgrading a deployed 0008 schema: every existing account keeps its row, its bench and its
    /// switches, starts with nothing recorded against its sign-in, and still goes with its user.
    #[tokio::test]
    async fn upgrading_to_0009_leaves_existing_accounts_with_no_sign_in_failure() {
        let Some(pool) = test_pool_at(&CORE_MIGRATIONS[..8]).await else { return skip_without_db() };
        let user = insert_user_without_notice(&pool, "upgrade9@example.com").await;
        sqlx::query(
            "INSERT INTO upstream_accounts (id, user_id, provider, label, priority, encrypted_payload, bench_until,
                                            bench_reason, refreshing_at, strip_claude_code_line, created_at, updated_at)
             VALUES ('acc_benched', $1, 'claude-code', 'a', 2, 'blob', '2030-01-01T00:00:00.000Z', '401', 'lock', TRUE, 'x', 'x'),
                    ('acc_plain', $1, 'codex', 'b', 1, 'blob', NULL, NULL, NULL, FALSE, 'x', 'x')",
        )
        .bind(&user.id)
        .execute(&pool)
        .await
        .expect("existing accounts");

        let applied = migrate(&pool, CORE_MIGRATIONS_TABLE, CORE_MIGRATIONS).await.expect("upgrade");
        assert_eq!(applied, ["0009_sign_in_state", "0010_account_cache_ttl", "0011_account_request_body", "0012_custom_count_tokens_mode", "0013_group_mcp_account", "0014_launch_keys_and_connector_use", "0015_opencode_go_slug", "0016_group_launch_settings"]);
        let benched = crate::db::accounts::get_account(&pool, &user.id, "acc_benched").await.unwrap().expect("the row type reads");
        assert_eq!(
            (benched.bench_until.as_deref(), benched.bench_reason.as_deref(), benched.refreshing_at.as_deref()),
            (Some("2030-01-01T00:00:00.000Z"), Some("401"), Some("lock")),
            "nothing else moves"
        );
        assert!(benched.strip_claude_code_line && benched.priority == 2);
        assert!(benched.refresh_failure_json.is_none() && benched.sign_in_rejected_at.is_none());
        let plain = crate::db::accounts::get_account(&pool, &user.id, "acc_plain").await.unwrap().expect("the row type reads");
        assert_eq!(crate::pool::sign_in::sign_in_state(&plain, 0), crate::pool::sign_in::SignIn::Ok);

        crate::pool::sign_in::mark_sign_in_rejected(&pool, &user.id, "codex", "acc_plain", 1_800_000_000_000).await.unwrap();
        let plain = crate::db::accounts::get_account(&pool, &user.id, "acc_plain").await.unwrap().unwrap();
        assert!(plain.sign_in_rejected_at.is_some(), "the new column takes a write");
        assert!(migrate(&pool, CORE_MIGRATIONS_TABLE, CORE_MIGRATIONS).await.unwrap().is_empty(), "a restart applies nothing");
        sqlx::query("DELETE FROM users WHERE id = $1").bind(&user.id).execute(&pool).await.unwrap();
        let left: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM upstream_accounts").fetch_one(&pool).await.unwrap();
        assert_eq!(left, 0, "the user cascade still reaches the rows");
    }

    /// Upgrading a deployed 0009 schema: every existing account, own or a custom endpoint's key
    /// row, starts with the cache switch off and keeps everything else, so no request changes.
    #[tokio::test]
    async fn upgrading_to_0010_leaves_every_existing_account_with_the_cache_switch_off() {
        let Some(pool) = test_pool_at(&CORE_MIGRATIONS[..9]).await else { return skip_without_db() };
        let user = insert_user_without_notice(&pool, "upgrade10@example.com").await;
        sqlx::query(
            "INSERT INTO upstream_accounts (id, user_id, provider, label, priority, encrypted_payload, strip_fast_mode,
                                            strip_claude_code_line, sign_in_rejected_at, created_at, updated_at)
             VALUES ('acc_cc', $1, 'claude-code', 'a', 2, 'blob', TRUE, TRUE, '2030-01-01T00:00:00.000Z', 'x', 'x'),
                    ('acc_gw', $1, 'my-endpoint', NULL, 1, 'blob', FALSE, FALSE, NULL, 'x', 'x')",
        )
        .bind(&user.id)
        .execute(&pool)
        .await
        .expect("existing accounts");

        let applied = migrate(&pool, CORE_MIGRATIONS_TABLE, CORE_MIGRATIONS).await.expect("upgrade");
        assert_eq!(applied, ["0010_account_cache_ttl", "0011_account_request_body", "0012_custom_count_tokens_mode", "0013_group_mcp_account", "0014_launch_keys_and_connector_use", "0015_opencode_go_slug", "0016_group_launch_settings"]);
        let cc = crate::db::accounts::get_account(&pool, &user.id, "acc_cc").await.unwrap().expect("the row type reads");
        assert!(!cc.force_cache_ttl_1h);
        assert_eq!(
            (cc.strip_fast_mode, cc.strip_claude_code_line, cc.priority, cc.sign_in_rejected_at.as_deref()),
            (true, true, 2, Some("2030-01-01T00:00:00.000Z")),
            "nothing else moves"
        );
        let gw = crate::db::accounts::get_account(&pool, &user.id, "acc_gw").await.unwrap().unwrap();
        assert!(!gw.force_cache_ttl_1h);

        let on = crate::db::accounts::AccountSettingsUpdate { force_cache_ttl_1h: Some(true), ..Default::default() };
        let stored = crate::db::accounts::update_account_settings(&pool, &user.id, "acc_gw", Some("my-endpoint"), on)
            .await
            .unwrap()
            .expect("own row");
        assert!(stored.force_cache_ttl_1h && !stored.strip_fast_mode, "the new column takes a write and only that one");
        assert!(migrate(&pool, CORE_MIGRATIONS_TABLE, CORE_MIGRATIONS).await.unwrap().is_empty(), "a restart applies nothing");
    }

    /// Upgrading a deployed 0010 schema: every existing account starts with `request_body_json`
    /// NULL and keeps all existing switches; writes touch only the new column and clear cleanly.
    #[tokio::test]
    async fn upgrading_to_0011_leaves_every_existing_account_with_null_request_body() {
        let Some(pool) = test_pool_at(&CORE_MIGRATIONS[..10]).await else { return skip_without_db() };
        let user = insert_user_without_notice(&pool, "upgrade11@example.com").await;
        sqlx::query(
            "INSERT INTO upstream_accounts (id, user_id, provider, label, priority, encrypted_payload, strip_fast_mode,
                                            strip_claude_code_line, force_cache_ttl_1h, created_at, updated_at)
             VALUES ('acc_gw', $1, 'venice', NULL, 1, 'blob', TRUE, FALSE, TRUE, 'x', 'x')",
        )
        .bind(&user.id)
        .execute(&pool)
        .await
        .expect("existing account");

        let applied = migrate(&pool, CORE_MIGRATIONS_TABLE, CORE_MIGRATIONS).await.expect("upgrade");
        assert_eq!(applied, ["0011_account_request_body", "0012_custom_count_tokens_mode", "0013_group_mcp_account", "0014_launch_keys_and_connector_use", "0015_opencode_go_slug", "0016_group_launch_settings"]);
        let gw = crate::db::accounts::get_account(&pool, &user.id, "acc_gw").await.unwrap().expect("the row type reads");
        assert_eq!(gw.request_body_json, None);
        assert_eq!((gw.strip_fast_mode, gw.strip_claude_code_line, gw.force_cache_ttl_1h), (true, false, true));

        let payload = r#"{"prompt_cache_retention":"24h"}"#;
        let saved = crate::db::accounts::update_account_settings(
            &pool,
            &user.id,
            "acc_gw",
            Some("venice"),
            crate::db::accounts::AccountSettingsUpdate { request_body_json: Some(Some(payload)), ..Default::default() },
        )
        .await
        .unwrap()
        .expect("own row");
        assert_eq!(saved.request_body_json.as_deref(), Some(payload));
        assert!(saved.strip_fast_mode && saved.force_cache_ttl_1h, "existing switches stay untouched");

        let cleared = crate::db::accounts::update_account_settings(
            &pool,
            &user.id,
            "acc_gw",
            Some("venice"),
            crate::db::accounts::AccountSettingsUpdate { request_body_json: Some(None), ..Default::default() },
        )
        .await
        .unwrap()
        .expect("cleared");
        assert_eq!(cleared.request_body_json, None);
        assert!(migrate(&pool, CORE_MIGRATIONS_TABLE, CORE_MIGRATIONS).await.unwrap().is_empty(), "a restart applies nothing");
    }

    /// Upgrading a deployed 0011 schema: existing custom providers without a `count_tokens_url`
    /// default to `'estimate'`, existing rows with a `count_tokens_url` backfill to `'url'`, and
    /// every other column stays intact.
    #[tokio::test]
    async fn upgrading_to_0012_sets_estimate_default_and_backfills_url_mode() {
        let Some(pool) = test_pool_at(&CORE_MIGRATIONS[..11]).await else { return skip_without_db() };
        let user = insert_user_without_notice(&pool, "upgrade12@example.com").await;
        sqlx::query(
            "INSERT INTO custom_providers (id, user_id, slug, name, format, base_url, count_tokens_url,
                                           models_mode, sort_order, created_at, updated_at)
             VALUES ('cprov_est', $1, 'venice', 'Venice', 'openai', 'https://api.venice.ai/api/v1', NULL, 'auto', 1, 'x', 'x'),
                    ('cprov_url', $1, 'gw', 'GW', 'openai', 'https://gw.example.com/v1', 'https://gw.example.com/count', 'auto', 2, 'x', 'x')",
        )
        .bind(&user.id)
        .execute(&pool)
        .await
        .expect("existing custom providers");

        let applied = migrate(&pool, CORE_MIGRATIONS_TABLE, CORE_MIGRATIONS).await.expect("upgrade");
        assert_eq!(applied, ["0012_custom_count_tokens_mode", "0013_group_mcp_account", "0014_launch_keys_and_connector_use", "0015_opencode_go_slug", "0016_group_launch_settings"]);

        let est = crate::db::custom_providers::get_custom_provider_by_id(&pool, &user.id, "cprov_est")
            .await
            .unwrap()
            .expect("estimate row");
        assert_eq!(est.count_tokens_mode, "estimate");
        assert_eq!(est.count_tokens_url, None);

        let url = crate::db::custom_providers::get_custom_provider_by_id(&pool, &user.id, "cprov_url")
            .await
            .unwrap()
            .expect("url row");
        assert_eq!(url.count_tokens_mode, "url");
        assert_eq!(url.count_tokens_url.as_deref(), Some("https://gw.example.com/count"));

        assert!(migrate(&pool, CORE_MIGRATIONS_TABLE, CORE_MIGRATIONS).await.unwrap().is_empty(), "a restart applies nothing");
    }

    /// Upgrading a deployed 0012 schema: existing groups keep every column and read with no MCP
    /// account; once one is set, removing the account clears it instead of failing the delete
    /// or taking the group with it.
    #[tokio::test]
    async fn upgrading_to_0013_adds_an_mcp_account_that_an_account_removal_clears() {
        let Some(pool) = test_pool_at(&CORE_MIGRATIONS[..12]).await else { return skip_without_db() };
        let user = insert_user_without_notice(&pool, "upgrade13@example.com").await;
        sqlx::query(
            "INSERT INTO upstream_accounts (id, user_id, provider, label, priority, encrypted_payload, created_at, updated_at)
             VALUES ('acc_cc', $1, 'claude-code', 'me', 1, 'x', 'x', 'x')",
        )
        .bind(&user.id)
        .execute(&pool)
        .await
        .expect("existing account");
        sqlx::query(
            "INSERT INTO model_groups (id, user_id, name, slug, strategy, created_at, updated_at)
             VALUES ('mgrp_cc', $1, 'Claude Code', 'claude-code', 'ordered', 'c', 'u')",
        )
        .bind(&user.id)
        .execute(&pool)
        .await
        .expect("existing group");

        let applied = migrate(&pool, CORE_MIGRATIONS_TABLE, CORE_MIGRATIONS).await.expect("upgrade");
        assert_eq!(applied, ["0013_group_mcp_account", "0014_launch_keys_and_connector_use", "0015_opencode_go_slug", "0016_group_launch_settings"]);

        let group = crate::db::model_groups::get_model_group_by_id(&pool, &user.id, "mgrp_cc").await.unwrap().expect("the row type reads");
        assert_eq!((group.slug.as_str(), group.created_at.as_str(), group.mcp_account_id.as_deref()), ("claude-code", "c", None));

        crate::db::model_groups::set_group_mcp_account(&pool, "mgrp_cc", Some("acc_cc")).await.unwrap();
        assert!(crate::db::accounts::remove_account(&pool, &user.id, "acc_cc").await.unwrap(), "the account goes");
        let group = crate::db::model_groups::get_model_group_by_id(&pool, &user.id, "mgrp_cc").await.unwrap().expect("the group stays");
        assert_eq!(group.mcp_account_id, None);

        assert!(migrate(&pool, CORE_MIGRATIONS_TABLE, CORE_MIGRATIONS).await.unwrap().is_empty(), "a restart applies nothing");
    }
    /// Upgrading a deployed 0013 schema: a CLI 2.7 launch key — a device key named
    /// `<agent>-launch@<device>` — becomes a launch key, so a session running across the deploy
    /// keeps its connectors; a setup key and a web key that merely carries the name do not. The
    /// connector-use record outlives the key it names.
    #[tokio::test]
    async fn upgrading_to_0014_marks_existing_launch_keys_only() {
        let Some(pool) = test_pool_at(&CORE_MIGRATIONS[..13]).await else { return skip_without_db() };
        let user = insert_user_without_notice(&pool, "upgrade14@example.com").await;
        sqlx::query(
            "INSERT INTO cli_devices (id, user_id, name, refresh_token_hash, created_at) VALUES ('dev_mac', $1, 'my-mac', 'h', 'c')",
        )
        .bind(&user.id)
        .execute(&pool)
        .await
        .expect("existing device");
        for (id, name, device) in [
            ("key_launch", "claude-code-launch@my-mac", Some("dev_mac")),
            ("key_setup", "claude-code@my-mac", Some("dev_mac")),
            ("key_web", "my-launch@thing", None),
        ] {
            sqlx::query(
                "INSERT INTO api_keys (id, user_id, name, key_prefix, key_hash, created_at, device_id)
                 VALUES ($1, $2, $3, 'p', $1, 'c', $4)",
            )
            .bind(id)
            .bind(&user.id)
            .bind(name)
            .bind(device)
            .execute(&pool)
            .await
            .expect("existing key");
        }

        let applied = migrate(&pool, CORE_MIGRATIONS_TABLE, CORE_MIGRATIONS).await.expect("upgrade");
        assert_eq!(applied, ["0014_launch_keys_and_connector_use", "0015_opencode_go_slug", "0016_group_launch_settings"]);

        let launch = |id: &'static str| {
            let pool = pool.clone();
            async move { crate::db::keys::launch_key(&pool, id).await.unwrap().map(|k| k.device_name) }
        };
        assert_eq!(launch("key_launch").await, Some(Some("my-mac".to_string())));
        assert_eq!(launch("key_setup").await, None);
        assert_eq!(launch("key_web").await, None);
        let all = crate::db::keys::list_keys(&pool, &user.id).await.expect("the row type reads");
        assert_eq!(all.len(), 3);

        let call = crate::db::mcp_connector_use::ConnectorCall {
            user_id: &user.id,
            api_key_id: "key_launch",
            api_key_name: "claude-code-launch@my-mac",
            device_id: Some("dev_mac"),
            device_name: Some("my-mac"),
            account_id: "acc_x",
            account_label: None,
            server_id: "mcpsrv_gmail",
            server_name: Some("Gmail"),
            failed: false,
        };
        crate::db::mcp_connector_use::record_call(&pool, &call).await.unwrap();
        sqlx::query("DELETE FROM cli_devices WHERE id = 'dev_mac'").execute(&pool).await.unwrap();
        let rows = crate::db::mcp_connector_use::list_for_user(&pool, &user.id, 10).await.unwrap();
        assert_eq!((rows.len(), rows[0].key_live, rows[0].device_name.as_deref()), (1, false, Some("my-mac")), "the device and its keys went, the record stays");

        assert!(migrate(&pool, CORE_MIGRATIONS_TABLE, CORE_MIGRATIONS).await.unwrap().is_empty(), "a restart applies nothing");
    }

    #[tokio::test]
    async fn upgrading_to_0015_moves_a_stored_opencode_go_slug_out_of_the_builtins_way() {
        let Some(pool) = test_pool_at(&CORE_MIGRATIONS[..14]).await else { return skip_without_db() };
        // `custom` has an endpoint with the slug, `cli` a CLI provider with it, `taken` an endpoint
        // whose first two new names are in use, `other` only looks similar, and `mate` borrows the
        // row of `taken`.
        let mut ids = std::collections::BTreeMap::new();
        for name in ["custom", "cli", "taken", "other", "mate"] {
            ids.insert(name, insert_user_without_notice(&pool, &format!("{name}15@example.com")).await.id);
        }
        for (user, slug) in [
            ("custom", "opencode-go"),
            ("custom", "my-gateway"),
            ("taken", "opencode-go"),
            ("taken", "opencode-go-custom"),
            ("other", "opencode-go-eu"),
        ] {
            sqlx::query(
                "INSERT INTO custom_providers (id, user_id, slug, name, format, base_url, created_at, updated_at)
                 VALUES ($1, $2, $3, 'n', 'openai', 'https://gw.example.com/v1', 'c', 'c')",
            )
            .bind(format!("cp_{user}_{slug}"))
            .bind(&ids[user])
            .bind(slug)
            .execute(&pool)
            .await
            .expect("existing endpoint");
        }
        for (user, slug) in [("cli", "opencode-go"), ("taken", "opencode-go-custom-2")] {
            let device = format!("dev_{user}");
            sqlx::query("INSERT INTO cli_devices (id, user_id, name, refresh_token_hash, created_at) VALUES ($1, $2, 'mac', $1, 'c')")
                .bind(&device)
                .bind(&ids[user])
                .execute(&pool)
                .await
                .expect("existing device");
            sqlx::query(
                "INSERT INTO cli_providers (id, user_id, device_id, slug, name, format, created_at, updated_at)
                 VALUES ($1, $2, $3, $4, 'n', 'openai', 'c', 'c')",
            )
            .bind(format!("clip_{user}"))
            .bind(&ids[user])
            .bind(&device)
            .bind(slug)
            .execute(&pool)
            .await
            .expect("existing CLI provider");
        }
        for (user, provider) in [("custom", "opencode-go"), ("cli", "opencode-go"), ("taken", "opencode-go"), ("other", "opencode-go-eu")] {
            sqlx::query(
                "INSERT INTO upstream_accounts (id, user_id, provider, priority, encrypted_payload, created_at, updated_at)
                 VALUES ($1, $2, $3, 1, 'blob', 'c', 'c')",
            )
            .bind(format!("acc_{user}"))
            .bind(&ids[user])
            .bind(provider)
            .execute(&pool)
            .await
            .expect("existing account");
        }
        // The second row is an orphan already under the new name; the renamed one replaces it.
        for (user, provider, strategy) in
            [("custom", "opencode-go", "round_robin"), ("custom", "opencode-go-custom", "ordered"), ("other", "opencode-go-eu", "ordered")]
        {
            sqlx::query("INSERT INTO provider_settings (user_id, provider, strategy, updated_at) VALUES ($1, $2, $3, 'c')")
                .bind(&ids[user])
                .bind(provider)
                .bind(strategy)
                .execute(&pool)
                .await
                .expect("existing settings");
        }
        // Both stored target forms, beside targets that must not move.
        let targets = [
            ("custom", r#"["opencode-go/kimi-k3",{"model":"opencode-go/glm","account_id":"acc_custom"},"my-gateway/opencode-go/x"]"#),
            ("other", r#"["opencode-go-eu/kimi-k3"]"#),
            ("mate", r#"["opencode-go/kimi-k3"]"#),
        ];
        for (user, targets) in targets {
            sqlx::query("INSERT INTO model_groups (id, user_id, name, slug, strategy, created_at, updated_at) VALUES ($1, $2, 'g', 'g', 'ordered', 'c', 'c')")
                .bind(format!("grp_{user}"))
                .bind(&ids[user])
                .execute(&pool)
                .await
                .expect("existing group");
            sqlx::query(
                "INSERT INTO model_group_models (id, user_id, group_id, name, targets_json, created_at, updated_at) VALUES ($1, $2, $3, 'm', $4, 'c', 'c')",
            )
            .bind(format!("mgm_{user}"))
            .bind(&ids[user])
            .bind(format!("grp_{user}"))
            .bind(targets)
            .execute(&pool)
            .await
            .expect("existing group model");
        }

        for (user, account, provider, model) in [
            ("custom", Some("acc_custom"), "opencode-go", "opencode-go/kimi-k3"),
            ("mate", Some("acc_taken"), "opencode-go", "opencode-go/kimi-k3"),
            ("mate", None, "opencode-go", "kimi-k3"),
            ("other", Some("acc_other"), "opencode-go-eu", "opencode-go-eu/kimi-k3"),
        ] {
            sqlx::query(
                "INSERT INTO request_logs (id, user_id, provider, model, account_id, status_code, latency_ms, created_at)
                 VALUES ($1, $2, $3, $4, $5, 200, 1, 'c')",
            )
            .bind(format!("log_{user}_{}", account.unwrap_or("none")))
            .bind(&ids[user])
            .bind(provider)
            .bind(model)
            .bind(account)
            .execute(&pool)
            .await
            .expect("existing log row");
        }

        let applied = migrate(&pool, CORE_MIGRATIONS_TABLE, CORE_MIGRATIONS).await.expect("upgrade");
        assert_eq!(applied, ["0015_opencode_go_slug", "0016_group_launch_settings"]);

        let pairs = |sql: &'static str| {
            let pool = pool.clone();
            async move { sqlx::query_as::<_, (String, String)>(sql).fetch_all(&pool).await.expect("rows") }
        };
        let owned = |rows: &[(&str, &str)]| rows.iter().map(|(a, b)| (a.to_string(), b.to_string())).collect::<Vec<_>>();
        assert_eq!(
            pairs(r#"SELECT id, slug FROM custom_providers ORDER BY id COLLATE "C""#).await,
            owned(&[
                ("cp_custom_my-gateway", "my-gateway"),
                ("cp_custom_opencode-go", "opencode-go-custom"),
                ("cp_other_opencode-go-eu", "opencode-go-eu"),
                ("cp_taken_opencode-go", "opencode-go-custom-3"),
                ("cp_taken_opencode-go-custom", "opencode-go-custom"),
            ])
        );
        assert_eq!(
            pairs("SELECT id, slug FROM cli_providers ORDER BY id").await,
            owned(&[("clip_cli", "opencode-go-custom"), ("clip_taken", "opencode-go-custom-2")])
        );
        assert_eq!(
            pairs("SELECT id, provider FROM upstream_accounts ORDER BY id").await,
            owned(&[
                ("acc_cli", "opencode-go-custom"),
                ("acc_custom", "opencode-go-custom"),
                ("acc_other", "opencode-go-eu"),
                ("acc_taken", "opencode-go-custom-3"),
            ])
        );
        assert_eq!(
            pairs(r#"SELECT provider, strategy FROM provider_settings ORDER BY provider COLLATE "C""#).await,
            owned(&[("opencode-go-custom", "round_robin"), ("opencode-go-eu", "ordered")])
        );
        assert_eq!(
            pairs("SELECT id, targets_json FROM model_group_models ORDER BY id").await,
            owned(&[
                (
                    "mgm_custom",
                    r#"["opencode-go-custom/kimi-k3",{"model":"opencode-go-custom/glm","account_id":"acc_custom"},"my-gateway/opencode-go/x"]"#
                ),
                ("mgm_mate", r#"["opencode-go-custom/kimi-k3"]"#),
                ("mgm_other", r#"["opencode-go-eu/kimi-k3"]"#),
            ])
        );
        assert_eq!(
            pairs("SELECT provider, model FROM request_logs ORDER BY id").await,
            owned(&[
                ("opencode-go-custom", "opencode-go-custom/kimi-k3"),
                ("opencode-go-custom-3", "opencode-go-custom-3/kimi-k3"),
                ("opencode-go-custom", "kimi-k3"),
                ("opencode-go-eu", "opencode-go-eu/kimi-k3"),
            ])
        );

        assert!(migrate(&pool, CORE_MIGRATIONS_TABLE, CORE_MIGRATIONS).await.unwrap().is_empty(), "a restart applies nothing");
    }

    /// Upgrading a deployed 0015 schema: an existing group starts with Chrome and Remote Control
    /// on and a shared model choice, and a write reaches that group only.
    #[tokio::test]
    async fn upgrading_to_0016_gives_existing_groups_the_launch_defaults() {
        use crate::db::model_groups::{get_model_group_by_id, set_group_launch, LaunchSettings};
        let Some(pool) = test_pool_at(&CORE_MIGRATIONS[..15]).await else { return skip_without_db() };
        let user = insert_user_without_notice(&pool, "upgrade16@example.com").await;
        for (id, slug) in [("mgrp_cc", "claude-code"), ("mgrp_x", "other")] {
            sqlx::query(
                "INSERT INTO model_groups (id, user_id, name, slug, strategy, created_at, updated_at)
                 VALUES ($1, $2, $3, $3, 'ordered', 'c', 'u')",
            )
            .bind(id)
            .bind(&user.id)
            .bind(slug)
            .execute(&pool)
            .await
            .expect("existing group");
        }

        let applied = migrate(&pool, CORE_MIGRATIONS_TABLE, CORE_MIGRATIONS).await.expect("upgrade");
        assert_eq!(applied, ["0016_group_launch_settings"]);
        let defaults = LaunchSettings { chrome: true, remote_control: true, separate_model: false };
        for id in ["mgrp_cc", "mgrp_x"] {
            let group = get_model_group_by_id(&pool, &user.id, id).await.unwrap().expect("the row type reads");
            assert_eq!((group.launch, group.updated_at.as_str()), (defaults, "u"));
        }

        let off = LaunchSettings { chrome: false, remote_control: false, separate_model: true };
        set_group_launch(&pool, "mgrp_cc", off).await.unwrap();
        assert_eq!(get_model_group_by_id(&pool, &user.id, "mgrp_cc").await.unwrap().unwrap().launch, off);
        assert_eq!(get_model_group_by_id(&pool, &user.id, "mgrp_x").await.unwrap().unwrap().launch, defaults);

        assert!(migrate(&pool, CORE_MIGRATIONS_TABLE, CORE_MIGRATIONS).await.unwrap().is_empty(), "a restart applies nothing");
    }
}
