//! The Teams and App connect migration history, applied after the core's (docs/database.md
//! § Migrations). Files live in `apps/api/crates/kano-proxy-api/migrations/` and are appended
//! here; applied files are immutable.
//!
//! The `cloud_` prefix on the history table, on every migration name and on the tables these
//! files create is historical: the features first shipped under that name, and deployed
//! databases record exactly these strings. The runner matches applied migrations by name, so a
//! renamed history table or migration would run the whole history again against tables that
//! already exist. Never change them.

use kano_proxy_core::db::Migration;

/// The stored name of this history's table (see the module comment for the prefix).
pub const SERVER_MIGRATIONS_TABLE: &str = "cloud_migrations";

pub const SERVER_MIGRATIONS: &[Migration] = &[
    Migration { name: "cloud_0001_baseline", sql: include_str!("../migrations/cloud_0001_baseline.sql") },
    Migration { name: "cloud_0002_team_share_usage", sql: include_str!("../migrations/cloud_0002_team_share_usage.sql") },
    Migration { name: "cloud_0003_team_limit_unlimited", sql: include_str!("../migrations/cloud_0003_team_limit_unlimited.sql") },
    Migration { name: "cloud_0004_connect", sql: include_str!("../migrations/cloud_0004_connect.sql") },
    Migration { name: "cloud_0005_team_share_switch", sql: include_str!("../migrations/cloud_0005_team_share_switch.sql") },
    Migration { name: "cloud_0006_team_pools", sql: include_str!("../migrations/cloud_0006_team_pools.sql") },
    Migration { name: "cloud_0007_retire_billing_data", sql: include_str!("../migrations/cloud_0007_retire_billing_data.sql") },
];

#[cfg(test)]
mod tests {
    use std::collections::{BTreeMap, BTreeSet};

    use super::*;
    use crate::teams::store::create_team;
    use crate::test_support::{pool_at, seed_account, seed_user_without_notice, skip_without_db, team_pool_state};
    use kano_proxy_core::db::accounts::{update_account_settings, AccountSettingsUpdate};
    use kano_proxy_core::db::{migrate, CORE_MIGRATIONS, CORE_MIGRATIONS_TABLE};
    use kano_proxy_core::pool::sign_in::{sign_in_state, SignIn};
    use kano_proxy_core::routing::candidates::resolve_candidates;
    use sqlx::PgPool;

    /// How many migrations of each history the deployed release has applied: core through 0014
    /// and the Teams and App connect history through cloud_0007. Raise both when a release that
    /// adds a migration ships; until then the test below runs that migration as the next upgrade.
    const DEPLOYED_CORE: usize = 14;
    const DEPLOYED_SERVER: usize = 7;
    /// The (table, column) pairs the pending migrations add, which rows are compared without.
    /// Empty while nothing is pending.
    const ADDED_COLUMNS: &[(&str, &str)] =
        &[("model_groups", "launch_chrome"), ("model_groups", "launch_remote_control"), ("model_groups", "launch_separate_model")];
    /// Constraints the pending migrations add to existing tables, as `constraint_defs` prints
    /// them. Empty while nothing is pending.
    const ADDED_CONSTRAINTS: &[&str] = &[];
    /// Tables whose rows the pending migrations rewrite on purpose: the generic row comparison
    /// leaves them out and the test asserts exactly what each one must hold instead. Empty while
    /// nothing is pending. Core 0015 renames a custom endpoint called `opencode-go` wherever its
    /// slug is a key.
    const REWRITTEN_TABLES: &[&str] =
        &["custom_providers", "model_group_models", "provider_settings", "request_logs", "upstream_accounts"];
    /// The tables the pending migrations create, which the comparison leaves out along with their
    /// constraints and indexes; the test asserts each one's own shape after the upgrade. Empty
    /// while nothing is pending.
    const ADDED_TABLES: &[&str] = &[];
    /// The billing tables cloud_0007 emptied. Nothing writes them, so a deployed database holds no
    /// row in any of them.
    const RETIRED_TABLES: &[&str] = &["cloud_checkouts", "cloud_payment_events", "cloud_requests", "cloud_subscriptions"];

    /// Every constraint in `public` but NOT NULL, as Postgres prints it (table, name, definition).
    async fn constraint_defs(pool: &PgPool) -> Vec<String> {
        sqlx::query_scalar(
            "SELECT conrelid::regclass::text || ' ' || conname || ' ' || pg_get_constraintdef(oid) FROM pg_constraint
             WHERE connamespace = 'public'::regnamespace AND contype IN ('f', 'p', 'u', 'c', 'x') ORDER BY 1",
        )
        .fetch_all(pool)
        .await
        .expect("constraints")
    }

    /// (table, column, type, nullable, default)
    type ColumnDef = (String, String, String, String, Option<String>);

    /// Every column in `public`. A set, so a before/after difference does not depend on the
    /// database's collation; the casts read `information_schema`'s domain types as text.
    async fn column_defs(pool: &PgPool) -> BTreeSet<ColumnDef> {
        let rows: Vec<ColumnDef> = sqlx::query_as(
            "SELECT table_name::text, column_name::text, data_type::text, is_nullable::text, column_default::text
             FROM information_schema.columns WHERE table_schema = 'public' ORDER BY 1, 2",
        )
        .fetch_all(pool)
        .await
        .expect("columns");
        rows.into_iter().collect()
    }

    /// Every index in `public`, constraint-backed ones included, as Postgres prints it.
    async fn index_defs(pool: &PgPool) -> Vec<String> {
        sqlx::query_scalar("SELECT indexdef FROM pg_indexes WHERE schemaname = 'public' ORDER BY 1").fetch_all(pool).await.expect("indexes")
    }

    /// Every user-defined trigger on a `public` table, as Postgres prints it.
    async fn trigger_defs(pool: &PgPool) -> Vec<String> {
        sqlx::query_scalar(
            "SELECT pg_get_triggerdef(t.oid) FROM pg_trigger t JOIN pg_class c ON c.oid = t.tgrelid
             WHERE c.relnamespace = 'public'::regnamespace AND NOT t.tgisinternal ORDER BY 1",
        )
        .fetch_all(pool)
        .await
        .expect("triggers")
    }

    async fn unvalidated_foreign_keys(pool: &PgPool) -> i64 {
        sqlx::query_scalar("SELECT COUNT(*) FROM pg_constraint WHERE contype = 'f' AND NOT convalidated").fetch_one(pool).await.expect("constraints")
    }

    /// Every row of every base table in `public`, by table, each row as its JSON object and sorted
    /// by that text so heap order does not matter. `left_out` names (table, column) pairs dropped
    /// from each row — the columns an upgrade adds — so the columns a row already had compare exactly.
    async fn table_rows(pool: &PgPool, left_out: &[(&str, &str)]) -> BTreeMap<String, Vec<serde_json::Value>> {
        let tables: Vec<String> = sqlx::query_scalar(
            "SELECT table_name::text FROM information_schema.tables WHERE table_schema = 'public' AND table_type = 'BASE TABLE' ORDER BY 1",
        )
        .fetch_all(pool)
        .await
        .expect("tables");
        let mut snapshot = BTreeMap::new();
        for table in tables {
            let mut row = "to_jsonb(t)".to_string();
            for (_, column) in left_out.iter().filter(|(owner, _)| *owner == table) {
                row.push_str(&format!(" - '{column}'"));
            }
            let rows: String = sqlx::query_scalar(&format!("SELECT COALESCE(jsonb_agg({row} ORDER BY ({row})::text), '[]')::text FROM public.\"{table}\" t"))
                .fetch_one(pool)
                .await
                .expect("rows");
            snapshot.insert(table, serde_json::from_str(&rows).expect("a JSON array"));
        }
        snapshot
    }

    /// The database as an additive upgrade must leave it, taken before the upgrade runs: every
    /// row in the columns it already had, and every constraint, index, trigger and column.
    struct Before {
        rows: BTreeMap<String, Vec<serde_json::Value>>,
        constraints: Vec<String>,
        indexes: Vec<String>,
        triggers: Vec<String>,
        columns: BTreeSet<ColumnDef>,
    }

    impl Before {
        async fn take(pool: &PgPool) -> Self {
            Self {
                rows: table_rows(pool, ADDED_COLUMNS).await,
                constraints: constraint_defs(pool).await,
                indexes: index_defs(pool).await,
                triggers: trigger_defs(pool).await,
                columns: column_defs(pool).await,
            }
        }

        /// What the `applied` migrations did, read before the test writes anything of its own:
        /// each history gained exactly their rows; no table came or went; every row reads as it
        /// did outside `ADDED_COLUMNS`; no constraint, index or trigger changed; no existing column
        /// changed or went (a rollback build reads every one of them); every foreign key is still
        /// validated; and the columns added are exactly `ADDED_COLUMNS`. A migration meant to do
        /// more than add columns fails here on purpose: widen the check to what it should change.
        async fn assert_only_added_columns(mut self, pool: &PgPool, applied: &[&str], rewrites: BTreeMap<String, Vec<serde_json::Value>>) {
            let mut rows_after = table_rows(pool, ADDED_COLUMNS).await;
            assert_eq!(rewrites.keys().map(String::as_str).collect::<Vec<_>>(), REWRITTEN_TABLES, "every rewritten table has its expected rows");
            for (table, mut expected) in rewrites {
                self.rows.remove(&table).expect("rewritten table existed");
                let mut after = rows_after.remove(&table).expect("rewritten table kept");
                after.sort_by_key(|row| row.to_string());
                expected.sort_by_key(|row| row.to_string());
                assert_eq!(after, expected, "{table} holds exactly the rewritten rows");
            }
            for history in [CORE_MIGRATIONS_TABLE, SERVER_MIGRATIONS_TABLE] {
                let before = self.rows.remove(history).expect("history table");
                let kept: Vec<_> = rows_after.remove(history).expect("history table").into_iter().filter(|row| !applied.iter().any(|name| row["name"] == *name)).collect();
                assert_eq!(kept, before, "{history} gains only the applied migrations");
            }
            let added_tables: Vec<&String> = rows_after.keys().filter(|table| !self.rows.contains_key(*table)).collect();
            assert_eq!(added_tables, ADDED_TABLES.to_vec(), "the upgrade adds exactly ADDED_TABLES");
            for table in ADDED_TABLES {
                assert_eq!(rows_after.remove(*table), Some(Vec::new()), "a new table starts empty");
            }
            assert_eq!(rows_after.keys().collect::<Vec<_>>(), self.rows.keys().collect::<Vec<_>>(), "no table is dropped");
            for (table, rows) in &self.rows {
                assert_eq!(&rows_after[table], rows, "no {table} row is rewritten, added or deleted outside the new columns");
            }
            let all_constraints = constraint_defs(pool).await;
            for added in ADDED_CONSTRAINTS {
                assert!(all_constraints.iter().any(|def| def == added), "the upgrade adds {added}");
            }
            let constraints: Vec<String> = all_constraints
                .into_iter()
                .filter(|def| !ADDED_TABLES.iter().any(|table| def.starts_with(&format!("{table} "))) && !ADDED_CONSTRAINTS.contains(&def.as_str()))
                .collect();
            assert_eq!(constraints, self.constraints, "no constraint is added to, dropped from or rewritten on an existing table but ADDED_CONSTRAINTS");
            let indexes: Vec<String> = index_defs(pool).await.into_iter().filter(|def| !ADDED_TABLES.iter().any(|table| def.contains(&format!(" ON public.{table} ")))).collect();
            assert_eq!(indexes, self.indexes, "no index is added to, dropped from or rewritten on an existing table");
            assert_eq!(trigger_defs(pool).await, self.triggers, "no trigger is added, dropped or rewritten");
            let columns_after = column_defs(pool).await;
            let changed: Vec<_> = self.columns.difference(&columns_after).collect();
            assert!(changed.is_empty(), "no existing column changes or goes: {changed:?}");
            assert_eq!(unvalidated_foreign_keys(pool).await, 0, "every foreign key is still validated");
            let added: BTreeSet<(&str, &str)> = columns_after
                .difference(&self.columns)
                .filter(|(table, ..)| !ADDED_TABLES.contains(&table.as_str()))
                .map(|(table, column, ..)| (table.as_str(), column.as_str()))
                .collect();
            assert_eq!(added, ADDED_COLUMNS.iter().copied().collect(), "the upgrade adds exactly ADDED_COLUMNS");
        }
    }

    /// docs/testing.md § Schema upgrades: a fresh database proves nothing about a deployed one.
    /// Start from the schema the deployed release runs, holding synthetic rows in every table of
    /// both histories a release still writes, then upgrade the way the binary does — core first,
    /// then the Teams and App connect history — and check the rows, their relationships and the
    /// behaviour that rides on them:
    /// - a custom endpoint called `opencode-go` moves to `opencode-go-custom` with its account,
    ///   settings and group target, leaving the name to the builtin; every other row is unchanged;
    /// - a team member's pool walk hands them the lent row with the owner's per-account switches,
    ///   and a borrower's settings write reaches no lent row while the owner's does;
    /// - a sign-in refusal recorded on a lent row shows on it without taking it out of the pool;
    /// - the cascades from core rows (`users`, `api_keys`, `upstream_accounts`) still reach the
    ///   team and connect rows that name them, and only those;
    /// - the team limit kinds stay what the CHECK admits;
    /// - a user can be deleted, and the cascade takes exactly their rows;
    /// - a restart finds neither history pending.
    #[tokio::test]
    async fn upgrading_the_deployed_schema_keeps_existing_rows_and_relationships() {
        let deployed_server = &SERVER_MIGRATIONS[..DEPLOYED_SERVER];
        let Some(pool) = pool_at(&CORE_MIGRATIONS[..DEPLOYED_CORE], deployed_server).await else {
            return skip_without_db();
        };
        // Raw SQL only until the upgrade has run: the build's row types read whatever columns
        // the pending migrations add.
        for id in ["owner", "member", "late"] {
            seed_user_without_notice(&pool, id).await;
        }
        seed_account(&pool, "acct_lent", "owner", "claude-code", "seat", 2, "2026-10-01T00:00:00.000Z").await;
        seed_account(&pool, "acct_gw", "owner", "team-gw", "gateway", 1, "2026-10-02T00:00:00.000Z").await;
        seed_account(&pool, "acct_go", "owner", "opencode-go", "go gateway", 1, "2026-10-02T00:00:00.000Z").await;
        seed_account(&pool, "acct_own", "member", "claude-code", "mine", 1, "2026-10-04T00:00:00.000Z").await;
        sqlx::raw_sql(
            "UPDATE upstream_accounts SET strip_claude_code_line = TRUE, bench_until = '2020-01-01T00:05:00.000Z', bench_reason = '401' WHERE id = 'acct_lent';
             UPDATE upstream_accounts SET strip_fast_mode = TRUE WHERE id = 'acct_own';
             INSERT INTO custom_providers (id, user_id, slug, name, format, base_url, count_tokens_url, created_at, updated_at)
               VALUES ('cp_1', 'owner', 'team-gw', 'Gateway', 'anthropic', 'https://gateway.example.test', NULL, '2026-10-02T00:00:00.000Z', '2026-10-02T00:00:00.000Z'),
                      ('cp_2', 'owner', 'team-oa', 'OpenAI GW', 'openai', 'https://oa.example.test/v1', 'https://oa.example.test/count', '2026-10-02T00:00:00.000Z', '2026-10-02T00:00:00.000Z'),
                      ('cp_3', 'owner', 'opencode-go', 'My Go', 'openai', 'https://go.example.test/v1', NULL, '2026-10-02T00:00:00.000Z', '2026-10-02T00:00:00.000Z');
             INSERT INTO provider_settings (user_id, provider, strategy, updated_at) VALUES ('late', 'grok', 'ordered', '2026-10-07T00:00:00.000Z'), ('owner', 'opencode-go', 'ordered', '2026-10-07T00:00:00.000Z');
             INSERT INTO model_groups (id, user_id, name, slug, strategy, created_at, updated_at) VALUES ('mgrp_1', 'owner', 'Claude Code', 'claude-code', 'ordered', '2026-10-03T00:00:00.000Z', '2026-10-03T00:00:00.000Z');
             INSERT INTO model_group_models (id, user_id, group_id, name, targets_json, created_at, updated_at)
               VALUES ('mgm_1', 'owner', 'mgrp_1', 'sonnet', '[\"claude-code/claude-sonnet-4\"]', '2026-10-03T00:00:00.000Z', '2026-10-03T00:00:00.000Z'),
                      ('mgm_2', 'owner', 'mgrp_1', 'kimi', '[\"opencode-go/kimi-k3\"]', '2026-10-03T00:00:00.000Z', '2026-10-03T00:00:00.000Z');
             INSERT INTO sessions (id, user_id, expires_at, created_at) VALUES ('sess_1', 'member', '2026-12-01T00:00:00.000Z', '2026-10-01T00:00:00.000Z');
             INSERT INTO api_keys (id, user_id, name, key_prefix, key_hash, created_at) VALUES ('key_1', 'member', 'Laptop', 'sk-kano-proxy-abcdef', 'hash_1', '2026-10-01T00:00:00.000Z');
             INSERT INTO cli_devices (id, user_id, name, refresh_token_hash, created_at) VALUES ('dev_1', 'late', 'my-mac', 'rt_hash', '2026-10-01T00:00:00.000Z');
             INSERT INTO api_keys (id, user_id, name, key_prefix, key_hash, created_at, device_id, launch)
               VALUES ('key_launch', 'late', 'claude-code-launch@my-mac', 'sk-kano-proxy-launch', 'hash_launch', '2026-10-01T00:00:00.000Z', 'dev_1', 1),
                      ('key_setup', 'late', 'claude-code@my-mac', 'sk-kano-proxy-setup0', 'hash_setup', '2026-10-01T00:00:00.000Z', 'dev_1', 0);
             UPDATE users SET notice_version = '2026-11-02', notice_accepted_at = '2026-11-03T00:00:00.000Z' WHERE id = 'owner';
             INSERT INTO notice_acceptances (user_id, version, accepted_at) VALUES ('owner', '2026-11-02', '2026-11-03T00:00:00.000Z');
             INSERT INTO cli_login_requests (id, device_name, code_hash, expires_at, created_at) VALUES ('clr_1', 'my-mac', 'clr_code_hash', '2026-10-01T00:10:00.000Z', '2026-10-01T00:00:00.000Z');
             INSERT INTO cli_providers (id, user_id, device_id, slug, name, format, created_at, updated_at)
               VALUES ('clip_1', 'late', 'dev_1', 'my-cli', 'My CLI', 'openai', '2026-10-01T00:00:00.000Z', '2026-10-01T00:00:00.000Z');
             INSERT INTO oauth_login_states (id, kind, user_id, provider, payload_json, expires_at, created_at)
               VALUES ('ols_1', 'account', 'owner', 'claude-code', '{}', '2026-10-01T00:10:00.000Z', '2026-10-01T00:00:00.000Z');
             INSERT INTO usage_snapshots (id, account_id, fetched_at, payload_json) VALUES ('snap_1', 'acct_own', '2026-10-04T00:00:00.000Z', '{}');
             INSERT INTO request_logs (id, user_id, api_key_id, provider, model, account_id, status_code, latency_ms, created_at, api_key_name, account_label)
               VALUES ('log_1', 'member', 'key_1', 'claude-code', 'claude-sonnet-4', 'acct_lent', 200, 1200, '2026-10-05T00:00:00.000Z', 'Laptop', 'seat'),
                      ('log_2', 'owner', NULL, 'opencode-go', 'opencode-go/kimi-k3', 'acct_go', 200, 900, '2026-10-05T00:00:00.000Z', NULL, 'go gateway');
             INSERT INTO mcp_connector_use (id, user_id, api_key_id, api_key_name, device_id, device_name, account_id, server_id, server_name, calls, first_used_at, last_used_at)
               VALUES ('mcpuse_1', 'late', 'key_launch', 'claude-code-launch@my-mac', 'dev_1', 'my-mac', 'acct_x', 'mcpsrv_gmail', 'Gmail', 3, '2026-10-06T00:00:00.000Z', '2026-10-06T00:00:00.000Z');
             INSERT INTO cloud_connect_keys (user_id, client_id, api_key_id, created_at) VALUES ('member', 'client_placeholder', 'key_1', 1);
             INSERT INTO cloud_connect_codes (code_hash, user_id, client_id, redirect_uri, code_challenge, created_at, expires_at)
               VALUES ('code_hash_1', 'member', 'client_placeholder', 'https://app.example.test/cb', 'challenge', 1, 2);
             INSERT INTO cloud_teams (id, owner_user_id, name, created_at) VALUES ('t1', 'owner', 'Kano', 1);
             INSERT INTO cloud_team_members (team_id, user_id, role, joined_at) VALUES ('t1', 'owner', 'owner', 1), ('t1', 'member', 'member', 1);
             INSERT INTO cloud_team_invites (id, team_id, email, created_at, expires_at) VALUES ('inv_1', 't1', 'late@example.test', 1, 2);
             INSERT INTO cloud_team_shares (team_id, account_id, created_at, show_usage) VALUES ('t1', 'acct_lent', 2, TRUE), ('t1', 'acct_gw', 3, FALSE), ('t1', 'acct_own', 4, FALSE);
             INSERT INTO cloud_team_share_off_periods (account_id, off_at, on_at) VALUES ('acct_lent', 1, 2);
             INSERT INTO cloud_team_limit_write_guards (id, valid) VALUES ('guard_1', 1);
             INSERT INTO cloud_team_pool_order (user_id, account_id, priority) VALUES ('member', 'acct_gw', 0);
             INSERT INTO cloud_team_limits (id, team_id, member_user_id, scope, kind, \"interval\", ceiling, reset_anchor, utc_offset_minutes, period_start, revision)
               VALUES ('l1', 't1', 'member', 'pool:owner', 'requests', 'monthly', 1000, 5, 480, 1, 3),
                      ('l2', 't1', 'member', 'account:acct_lent', 'unlimited', 'total', 0, NULL, 0, NULL, 0),
                      ('l5', 't1', 'member', 'pool:owner/codex', 'usd', 'weekly', 4, NULL, 0, NULL, 1),
                      ('l6', 't1', 'member', 'model:acct_lent/claude-sonnet-4', 'usd', 'daily', 2, NULL, 0, NULL, 0),
                      ('l9', 't1', 'owner', 'share:acct_lent', 'requests', 'daily', 50, NULL, 0, NULL, 2),
                      ('l10', 't1', 'member', 'share:acct_own', 'usd', 'monthly', 3, NULL, 0, NULL, 0);
             INSERT INTO cloud_team_requests (id, limit_id, member_user_id, window_start, state, created_at)
               VALUES ('r1', 'l1', 'member', 1, 'consumed', 2), ('r3', 'l9', 'member', 1, 'reserved', 2);",
        )
        .execute(&pool)
        .await
        .expect("existing data");
        let before = Before::take(&pool).await;
        let empty: Vec<&String> = before.rows.iter().filter(|(_, rows)| rows.is_empty()).map(|(table, _)| table).collect();
        assert_eq!(empty, RETIRED_TABLES.to_vec(), "every table a release still writes holds an existing row before the upgrade");

        let applied_core = migrate(&pool, CORE_MIGRATIONS_TABLE, CORE_MIGRATIONS).await.expect("core upgrade");
        let applied_server = migrate(&pool, SERVER_MIGRATIONS_TABLE, SERVER_MIGRATIONS).await.expect("server upgrade");
        let pending = |history: &[Migration], deployed: usize| history[deployed..].iter().map(|m| m.name).collect::<Vec<_>>();
        assert_eq!(applied_core, pending(CORE_MIGRATIONS, DEPLOYED_CORE));
        assert_eq!(applied_server, pending(SERVER_MIGRATIONS, DEPLOYED_SERVER));
        // Nothing above wrote, so this is the upgrade alone: the slug reads `opencode-go-custom`
        // wherever it was `opencode-go`, and every other row and value is as it was.
        let renamed = REWRITTEN_TABLES
            .iter()
            .map(|table| {
                let rows = serde_json::to_string(&before.rows[*table]).expect("rows");
                let expected = rows.replace("opencode-go", "opencode-go-custom");
                assert_ne!(rows, expected, "{table} holds a row to rename");
                (table.to_string(), serde_json::from_str(&expected).expect("rows"))
            })
            .collect();
        before.assert_only_added_columns(&pool, &[applied_core, applied_server].concat(), renamed).await;
        let access: Vec<String> = sqlx::query_scalar("SELECT access FROM cloud_team_shares ORDER BY account_id").fetch_all(&pool).await.expect("access");
        assert_eq!(access, ["restricted"; 3], "every share keeps its access");
        assert!(migrate(&pool, CORE_MIGRATIONS_TABLE, CORE_MIGRATIONS).await.expect("restart").is_empty());
        assert!(migrate(&pool, SERVER_MIGRATIONS_TABLE, SERVER_MIGRATIONS).await.expect("restart").is_empty());

        // The current build against the upgraded database: the core's candidate path with the
        // team extension composed in, as the binary does.
        let state = team_pool_state(pool.clone());
        let own_go = resolve_candidates(&state, "owner", "opencode-go-custom/kimi-k3").await.expect("candidates").expect("resolves").candidates;
        assert_eq!(own_go.iter().map(|c| c.account.id.as_str()).collect::<Vec<_>>(), ["acct_go"], "the owner's endpoint answers under its new slug");
        let builtin_go = resolve_candidates(&state, "owner", "opencode-go/kimi-k3").await.expect("candidates").expect("resolves").candidates;
        assert!(builtin_go.is_empty(), "the old name is the builtin's, with no account bound yet");
        let walk = || async {
            resolve_candidates(&state, "member", "claude-code/claude-sonnet-4")
                .await
                .expect("candidates")
                .expect("resolves")
                .candidates
                .iter()
                .map(|c| (c.account.id.clone(), c.account.strip_fast_mode, c.account.strip_claude_code_line, c.account.force_cache_ttl_1h, sign_in_state(&c.account, 1_800_000_000_000)))
                .collect::<Vec<_>>()
        };
        assert_eq!(
            walk().await,
            [("acct_own".to_string(), true, false, false, SignIn::Ok), ("acct_lent".to_string(), false, true, false, SignIn::Ok)],
            "the member's own row carries the member's switches; the lent row, its old 401 bench long over, carries the owner's"
        );
        let cache_on = AccountSettingsUpdate { force_cache_ttl_1h: Some(true), ..Default::default() };
        assert_eq!(update_account_settings(&pool, "member", "acct_lent", Some("claude-code"), cache_on).await.expect("member write"), None, "a borrower's write reaches no lent row");
        update_account_settings(&pool, "owner", "acct_lent", Some("claude-code"), cache_on).await.expect("owner write").expect("owner's row");
        let custom_body = AccountSettingsUpdate { request_body_json: Some(Some(r#"{"prompt_cache_retention":"24h"}"#)), ..Default::default() };
        assert_eq!(update_account_settings(&pool, "member", "acct_gw", Some("team-gw"), custom_body).await.expect("member write"), None, "a borrower cannot set custom request fields on a lent endpoint");
        update_account_settings(&pool, "owner", "acct_gw", Some("team-gw"), custom_body).await.expect("owner write").expect("owner's custom endpoint row");
        let gw_candidates = resolve_candidates(&state, "member", "team-gw/claude-sonnet-4").await.expect("gw candidates").expect("gw resolves").candidates;
        assert_eq!(gw_candidates.len(), 1);
        assert_eq!(gw_candidates[0].account.request_body_json.as_deref(), Some(r#"{"prompt_cache_retention":"24h"}"#), "a lent custom endpoint carries the owner's custom request fields");
        // 0016: an existing group launches Claude Code with Chrome and Remote Control on.
        let group = kano_proxy_core::db::model_groups::get_model_group_by_id(&pool, "owner", "mgrp_1").await.expect("group read").expect("the group stays");
        assert_eq!(group.launch, kano_proxy_core::db::model_groups::LaunchSettings::DEFAULT);
        // The owner names their own lent row as the group's MCP account.
        kano_proxy_core::db::model_groups::set_group_mcp_account(&pool, "mgrp_1", Some("acct_lent")).await.expect("mcp account");
        // 0014's launch keys stay launch keys; a setup key and a web key do not become one.
        // Connector use outlives the key and its device and goes with the user.
        let launch = |id: &'static str| {
            let pool = pool.clone();
            async move { kano_proxy_core::db::keys::launch_key(&pool, id).await.expect("launch key read").is_some() }
        };
        assert_eq!((launch("key_launch").await, launch("key_setup").await, launch("key_1").await), (true, false, false));
        let call = kano_proxy_core::db::mcp_connector_use::ConnectorCall {
            user_id: "late",
            api_key_id: "key_launch",
            api_key_name: "claude-code-launch@my-mac",
            device_id: Some("dev_1"),
            device_name: Some("my-mac"),
            account_id: "acct_x",
            account_label: None,
            server_id: "mcpsrv_gmail",
            server_name: Some("Gmail"),
            failed: false,
        };
        kano_proxy_core::db::mcp_connector_use::record_call(&pool, &call).await.expect("connector use");
        let calls: i32 = sqlx::query_scalar("SELECT calls FROM mcp_connector_use WHERE id = 'mcpuse_1'").fetch_one(&pool).await.expect("calls");
        assert_eq!(calls, 4, "a call counts on the existing record");
        sqlx::query("DELETE FROM cli_devices WHERE id = 'dev_1'").execute(&pool).await.expect("revoke device");
        let scalar = |sql: &'static str| async { sqlx::query_scalar::<_, i64>(sql).fetch_one(&pool).await.expect("count") };
        assert_eq!(scalar("SELECT COUNT(*) FROM api_keys WHERE user_id = 'late'").await, 0, "the device's keys go with it");
        assert_eq!(scalar("SELECT COUNT(*) FROM mcp_connector_use").await, 1, "the connector record stays");
        // Upstream refuses the lent account, recorded where dispatch records it: on the owner's row.
        sqlx::query("UPDATE upstream_accounts SET sign_in_rejected_at = '2026-11-15T09:24:53.000Z' WHERE id = 'acct_lent'").execute(&pool).await.expect("refusal");
        assert_eq!(
            walk().await,
            [("acct_own".to_string(), true, false, false, SignIn::Ok), ("acct_lent".to_string(), false, true, true, SignIn::Expired)],
            "the member's walk reads the owner's write and the refusal off the lent row, and still has the row to retry"
        );

        // The sharing switch (cloud_0005) on the upgraded schema, past its one closed period: an
        // open period takes the lent
        // row out of the member's walk, a share holds one open period at most, and closing it
        // puts the row back.
        let off = |off_at: i64| sqlx::query("INSERT INTO cloud_team_share_off_periods (account_id, off_at) VALUES ('acct_lent', $1)").bind(off_at).execute(&pool);
        off(1).await.expect("off");
        assert_eq!(walk().await.iter().map(|c| c.0.as_str()).collect::<Vec<_>>(), ["acct_own"], "an off share leaves the member's walk");
        assert!(off(2).await.is_err(), "one open period per share");
        sqlx::query("UPDATE cloud_team_share_off_periods SET on_at = 2").execute(&pool).await.expect("on");
        assert_eq!(walk().await.len(), 2, "back on, the lent row is in the walk again");
        off(3).await.expect("off again");

        // The limit kinds the CHECK admits.
        let limit = |id: &'static str, kind: &'static str| {
            sqlx::query("INSERT INTO cloud_team_limits (id, team_id, member_user_id, scope, kind, \"interval\", ceiling) VALUES ($1, 't1', 'member', 'pool:owner/claude-code', $2, 'total', 0)")
                .bind(id)
                .bind(kind)
                .execute(&pool)
        };
        limit("l3", "usd").await.expect("usd is a kind");
        assert!(limit("l4", "tokens").await.is_err(), "an unknown kind is refused");

        // The cascades from core rows reach the team and connect rows that name them, and only
        // those.
        let count = |sql: &'static str| async { sqlx::query_scalar::<_, i64>(sql).fetch_one(&pool).await.expect("count") };
        assert!(
            sqlx::query("INSERT INTO cloud_connect_keys (user_id, client_id, api_key_id, created_at) VALUES ('member', 'other', 'key_missing', 3)").execute(&pool).await.is_err(),
            "a mapping must name an existing key"
        );
        sqlx::query("DELETE FROM api_keys WHERE id = 'key_1'").execute(&pool).await.expect("revoke");
        assert_eq!(count("SELECT COUNT(*) FROM cloud_connect_keys").await, 0, "revoking the key drops its mapping");
        assert_eq!(count("SELECT COUNT(*) FROM cloud_connect_codes").await, 1, "a code belongs to the user, not the key");
        sqlx::query("DELETE FROM upstream_accounts WHERE id = 'acct_lent'").execute(&pool).await.expect("delete account");
        let shares: Vec<String> = sqlx::query_scalar("SELECT account_id FROM cloud_team_shares").fetch_all(&pool).await.expect("shares");
        assert_eq!(shares, ["acct_gw", "acct_own"], "the share goes with its account and the others stay");
        assert_eq!(count("SELECT COUNT(*) FROM cloud_team_share_off_periods").await, 0, "its off periods go with the share");
        let mcp: Option<String> = sqlx::query_scalar("SELECT mcp_account_id FROM model_groups WHERE id = 'mgrp_1'").fetch_one(&pool).await.expect("group stays");
        assert_eq!(mcp, None, "removing the account clears the group's MCP account and keeps the group");
        assert_eq!(count("SELECT COUNT(*) FROM cloud_team_pool_order").await, 1);
        sqlx::query("DELETE FROM upstream_accounts WHERE id = 'acct_gw'").execute(&pool).await.expect("delete account");
        assert_eq!(count("SELECT COUNT(*) FROM cloud_team_pool_order").await, 0, "a pool order goes with its account");
        assert_eq!(count("SELECT COUNT(*) FROM cloud_team_limits").await, 7, "limits outlive the account; retention sweeps them");
        sqlx::query("DELETE FROM users WHERE id = 'late'").execute(&pool).await.expect("delete user");
        assert_eq!(count("SELECT COUNT(*) FROM provider_settings WHERE user_id = 'late'").await, 0, "a deleted user's settings go with them");
        assert_eq!(count("SELECT COUNT(*) FROM mcp_connector_use").await, 0, "and their connector record");
        assert_eq!(count("SELECT COUNT(*) FROM cloud_team_invites").await, 1, "an invite is addressed by email, not by user");

        // The member goes, and takes exactly their own rows: membership, the limits on them (and the ledger under
        // those limits), their session and their connect code. A reservation they made under the
        // owner's cap stays with that cap (its member column is no foreign key), and their request
        // log stays, as every log row outlives its user.
        sqlx::query("DELETE FROM users WHERE id = 'member'").execute(&pool).await.expect("a user can be deleted");
        assert_eq!(count("SELECT COUNT(*) FROM cloud_team_members").await, 1, "the member's membership goes");
        let limits: Vec<String> = sqlx::query_scalar("SELECT id FROM cloud_team_limits ORDER BY id").fetch_all(&pool).await.expect("limits");
        assert_eq!(limits, ["l9"], "the limits on the member go; the owner's cap stays");
        let ledger: Vec<String> = sqlx::query_scalar("SELECT id FROM cloud_team_requests ORDER BY id").fetch_all(&pool).await.expect("ledger");
        assert_eq!(ledger, ["r3"], "the ledger under the member's limits goes with them");
        assert_eq!(count("SELECT COUNT(*) FROM sessions").await, 0, "and their session");
        assert_eq!(count("SELECT COUNT(*) FROM cloud_connect_codes").await, 0, "and their connect code");
        assert_eq!(count("SELECT COUNT(*) FROM request_logs WHERE user_id = 'member'").await, 1, "request logs outlive their user");
        // The owner goes too, and the team with them.
        sqlx::query("DELETE FROM users WHERE id = 'owner'").execute(&pool).await.expect("the owner can be deleted");
        for table in ["cloud_teams", "cloud_team_members", "cloud_team_invites", "cloud_team_shares", "cloud_team_limits", "cloud_team_requests", "upstream_accounts", "users"] {
            let rows: i64 = sqlx::query_scalar(&format!("SELECT COUNT(*) FROM {table}")).fetch_one(&pool).await.expect("count");
            assert_eq!(rows, 0, "{table} is empty once both users are gone");
        }
        assert_eq!(unvalidated_foreign_keys(&pool).await, 0, "every foreign key is still validated");
    }

    /// An instance that has only ever run the core, with users and their rows, starts the server
    /// binary for the first time: the whole Teams and App connect history applies on top, adds
    /// only its own empty tables, leaves every core row, constraint, index, trigger and column as
    /// it was, and a restart applies nothing. The new tables then take rows that name the
    /// existing users, and a user can still be deleted.
    #[tokio::test]
    async fn a_core_only_database_with_users_accepts_the_whole_second_history() {
        let Some(pool) = pool_at(CORE_MIGRATIONS, &[]).await else { return skip_without_db() };
        for id in ["owner", "member"] {
            seed_user_without_notice(&pool, id).await;
        }
        seed_account(&pool, "acct_1", "owner", "claude-code", "seat", 0, "2026-10-01T00:00:00.000Z").await;
        sqlx::raw_sql(
            "INSERT INTO sessions (id, user_id, expires_at, created_at) VALUES ('sess_1', 'member', '2026-12-01T00:00:00.000Z', '2026-10-01T00:00:00.000Z');
             INSERT INTO api_keys (id, user_id, name, key_prefix, key_hash, created_at) VALUES ('key_1', 'member', 'Laptop', 'sk-kano-proxy-abcdef', 'hash_1', '2026-10-01T00:00:00.000Z');
             INSERT INTO model_groups (id, user_id, name, slug, strategy, created_at, updated_at) VALUES ('mgrp_1', 'owner', 'Claude Code', 'claude-code', 'ordered', '2026-10-03T00:00:00.000Z', '2026-10-03T00:00:00.000Z');",
        )
        .execute(&pool)
        .await
        .expect("existing data");
        let rows = table_rows(&pool, &[]).await;
        assert!(!rows.contains_key(SERVER_MIGRATIONS_TABLE), "the core alone never created the second history");
        let (constraints, indexes, triggers, columns) = (constraint_defs(&pool).await, index_defs(&pool).await, trigger_defs(&pool).await, column_defs(&pool).await);

        let applied = migrate(&pool, SERVER_MIGRATIONS_TABLE, SERVER_MIGRATIONS).await.expect("first start");
        assert_eq!(applied, SERVER_MIGRATIONS.iter().map(|m| m.name).collect::<Vec<_>>());
        assert_eq!(applied.len(), 7);

        let mut after = table_rows(&pool, &[]).await;
        assert_eq!(after.remove(SERVER_MIGRATIONS_TABLE).expect("history table").len(), applied.len(), "the history records every migration");
        let added: Vec<String> = after.keys().filter(|table| !rows.contains_key(*table)).cloned().collect();
        assert!(!added.is_empty() && added.iter().all(|table| table.starts_with("cloud_")), "only the history's own tables are added: {added:?}");
        for table in &added {
            assert_eq!(after.remove(table), Some(Vec::new()), "{table} starts empty");
        }
        assert_eq!(after, rows, "no core row is rewritten, added or deleted");
        let own = |def: &String| def.starts_with("cloud_") || def.contains(" ON public.cloud_");
        assert_eq!(constraint_defs(&pool).await.into_iter().filter(|def| !own(def)).collect::<Vec<_>>(), constraints, "no core constraint changes");
        assert_eq!(index_defs(&pool).await.into_iter().filter(|def| !own(def)).collect::<Vec<_>>(), indexes, "no core index changes");
        assert_eq!(trigger_defs(&pool).await, triggers, "no trigger is added, dropped or rewritten");
        let columns_after = column_defs(&pool).await;
        assert!(columns.is_subset(&columns_after), "no core column changes or goes");
        assert!(columns_after.difference(&columns).all(|(table, ..)| table.starts_with("cloud_")), "only the new tables bring columns");
        assert_eq!(unvalidated_foreign_keys(&pool).await, 0, "every foreign key is validated");
        assert!(migrate(&pool, CORE_MIGRATIONS_TABLE, CORE_MIGRATIONS).await.expect("restart").is_empty());
        assert!(migrate(&pool, SERVER_MIGRATIONS_TABLE, SERVER_MIGRATIONS).await.expect("restart").is_empty());

        // The existing users form a team, share the existing account and connect an app.
        let team = create_team(&pool, "owner", "Team", 1).await.expect("create").expect("team");
        sqlx::query("INSERT INTO cloud_team_members (team_id, user_id, role, joined_at) VALUES ($1, 'member', 'member', 2)").bind(&team.id).execute(&pool).await.expect("join");
        sqlx::query("INSERT INTO cloud_team_shares (team_id, account_id, created_at) VALUES ($1, 'acct_1', 3)").bind(&team.id).execute(&pool).await.expect("share");
        sqlx::query("INSERT INTO cloud_connect_keys (user_id, client_id, api_key_id, created_at) VALUES ('member', 'example-app', 'key_1', 4)").execute(&pool).await.expect("connect");
        sqlx::query("DELETE FROM users WHERE id = 'member'").execute(&pool).await.expect("a user can be deleted");
        let count = |sql: &'static str| async { sqlx::query_scalar::<_, i64>(sql).fetch_one(&pool).await.expect("count") };
        assert_eq!(count("SELECT COUNT(*) FROM cloud_team_members").await, 1, "the member's membership goes with them");
        assert_eq!(count("SELECT COUNT(*) FROM cloud_connect_keys").await, 0, "and their app connection");
        assert_eq!(count("SELECT COUNT(*) FROM cloud_team_shares").await, 1, "the owner's share stays");
    }

    /// How many core migrations the last public release without this history had applied:
    /// v4.30.0 stops at core 0012 and has no second history.
    const PUBLIC_RELEASE_CORE: usize = 12;
    /// What the core migrations after that release add to tables it already had: the
    /// (table, column) pairs, and the one constraint, as `constraint_defs` prints it.
    const PUBLIC_UPGRADE_COLUMNS: &[(&str, &str)] = &[
        ("api_keys", "launch"),
        ("model_groups", "launch_chrome"),
        ("model_groups", "launch_remote_control"),
        ("model_groups", "launch_separate_model"),
        ("model_groups", "mcp_account_id"),
    ];
    const PUBLIC_UPGRADE_CONSTRAINT: &str =
        "model_groups model_groups_mcp_account_id_fkey FOREIGN KEY (mcp_account_id) REFERENCES upstream_accounts(id) ON DELETE SET NULL";

    /// An instance on that release, with users and their rows, updates to this build in one
    /// start: the pending core migrations and then the whole Teams and App connect history
    /// apply, every existing row reads as before outside the columns the core adds, the
    /// only new tables are the core's connector record and this history's own, each empty, and
    /// a restart applies nothing. The existing rows then work with what was added.
    #[tokio::test]
    async fn the_last_public_release_upgrades_through_both_histories() {
        assert_eq!(CORE_MIGRATIONS[PUBLIC_RELEASE_CORE - 1].name, "0012_custom_count_tokens_mode");
        let Some(pool) = pool_at(&CORE_MIGRATIONS[..PUBLIC_RELEASE_CORE], &[]).await else { return skip_without_db() };
        for id in ["owner", "member"] {
            seed_user_without_notice(&pool, id).await;
        }
        seed_account(&pool, "acct_1", "owner", "claude-code", "seat", 0, "2026-10-01T00:00:00.000Z").await;
        sqlx::raw_sql(
            "INSERT INTO sessions (id, user_id, expires_at, created_at) VALUES ('sess_1', 'member', '2026-12-01T00:00:00.000Z', '2026-10-01T00:00:00.000Z');
             INSERT INTO api_keys (id, user_id, name, key_prefix, key_hash, created_at) VALUES ('key_1', 'member', 'Laptop', 'sk-kano-proxy-abcdef', 'hash_1', '2026-10-01T00:00:00.000Z');
             INSERT INTO model_groups (id, user_id, name, slug, strategy, created_at, updated_at) VALUES ('mgrp_1', 'owner', 'Claude Code', 'claude-code', 'ordered', '2026-10-03T00:00:00.000Z', '2026-10-03T00:00:00.000Z');",
        )
        .execute(&pool)
        .await
        .expect("existing data");
        let mut rows = table_rows(&pool, PUBLIC_UPGRADE_COLUMNS).await;
        assert_eq!(rows.remove(CORE_MIGRATIONS_TABLE).expect("core history").len(), PUBLIC_RELEASE_CORE);
        assert!(!rows.contains_key(SERVER_MIGRATIONS_TABLE), "that release never created the second history");
        for table in ["users", "upstream_accounts", "sessions", "api_keys", "model_groups"] {
            assert!(!rows[table].is_empty(), "{table} holds a row before the upgrade");
        }
        let (constraints, indexes, triggers, columns) = (constraint_defs(&pool).await, index_defs(&pool).await, trigger_defs(&pool).await, column_defs(&pool).await);

        // The binary's order: the core history first, then this one.
        let core = migrate(&pool, CORE_MIGRATIONS_TABLE, CORE_MIGRATIONS).await.expect("core upgrade");
        assert_eq!(core, CORE_MIGRATIONS[PUBLIC_RELEASE_CORE..].iter().map(|m| m.name).collect::<Vec<_>>());
        assert_eq!(core, ["0013_group_mcp_account", "0014_launch_keys_and_connector_use", "0015_opencode_go_slug", "0016_group_launch_settings"]);
        let server = migrate(&pool, SERVER_MIGRATIONS_TABLE, SERVER_MIGRATIONS).await.expect("first start of the second history");
        assert_eq!(server, SERVER_MIGRATIONS.iter().map(|m| m.name).collect::<Vec<_>>());

        let mut after = table_rows(&pool, PUBLIC_UPGRADE_COLUMNS).await;
        assert_eq!(after.remove(CORE_MIGRATIONS_TABLE).expect("core history").len(), CORE_MIGRATIONS.len(), "the core history records every migration");
        assert_eq!(after.remove(SERVER_MIGRATIONS_TABLE).expect("second history").len(), SERVER_MIGRATIONS.len(), "and so does the second");
        let added: Vec<String> = after.keys().filter(|table| !rows.contains_key(*table)).cloned().collect();
        let new_table = |table: &str| table == "mcp_connector_use" || table.starts_with("cloud_");
        assert!(added.iter().any(|table| table == "mcp_connector_use") && added.iter().all(|table| new_table(table)), "only the new tables are added: {added:?}");
        for table in &added {
            assert_eq!(after.remove(table), Some(Vec::new()), "{table} starts empty");
        }
        assert_eq!(after, rows, "no existing row is rewritten, added or deleted outside the added columns");

        let own = |def: &String| def.starts_with("cloud_") || def.starts_with("mcp_connector_use ") || def.contains(" ON public.cloud_") || def.contains(" ON public.mcp_connector_use ");
        let constraints_after: Vec<String> = constraint_defs(&pool).await.into_iter().filter(|def| !own(def)).collect();
        let mut expected = constraints.clone();
        expected.push(PUBLIC_UPGRADE_CONSTRAINT.to_string());
        expected.sort();
        assert_eq!(constraints_after, expected, "the only constraint added to an existing table is the group's MCP account");
        assert_eq!(index_defs(&pool).await.into_iter().filter(|def| !own(def)).collect::<Vec<_>>(), indexes, "no existing index changes");
        assert_eq!(trigger_defs(&pool).await, triggers, "no trigger is added, dropped or rewritten");
        let columns_after = column_defs(&pool).await;
        assert!(columns.is_subset(&columns_after), "no existing column changes or goes");
        let extra: Vec<(&str, &str)> = columns_after.difference(&columns).filter(|(table, ..)| !new_table(table)).map(|(table, column, ..)| (table.as_str(), column.as_str())).collect();
        assert_eq!(extra, PUBLIC_UPGRADE_COLUMNS, "existing tables gain exactly the declared columns");
        assert_eq!(unvalidated_foreign_keys(&pool).await, 0, "every foreign key is validated");
        assert!(migrate(&pool, CORE_MIGRATIONS_TABLE, CORE_MIGRATIONS).await.expect("restart").is_empty());
        assert!(migrate(&pool, SERVER_MIGRATIONS_TABLE, SERVER_MIGRATIONS).await.expect("restart").is_empty());

        // The added columns take their defaults on the rows that were already there.
        let count = |sql: &'static str| async { sqlx::query_scalar::<_, i64>(sql).fetch_one(&pool).await.expect("count") };
        assert_eq!(count("SELECT COUNT(*) FROM api_keys WHERE id = 'key_1' AND launch = 0").await, 1, "an existing key is not a launch key");
        assert_eq!(count("SELECT COUNT(*) FROM model_groups WHERE id = 'mgrp_1' AND mcp_account_id IS NULL").await, 1, "an existing group names no MCP account");

        // The existing users form a team, share the existing account and connect an app, and a
        // user can still be deleted.
        let team = create_team(&pool, "owner", "Team", 1).await.expect("create").expect("team");
        sqlx::query("INSERT INTO cloud_team_members (team_id, user_id, role, joined_at) VALUES ($1, 'member', 'member', 2)").bind(&team.id).execute(&pool).await.expect("join");
        sqlx::query("INSERT INTO cloud_team_shares (team_id, account_id, created_at) VALUES ($1, 'acct_1', 3)").bind(&team.id).execute(&pool).await.expect("share");
        sqlx::query("INSERT INTO cloud_connect_keys (user_id, client_id, api_key_id, created_at) VALUES ('member', 'example-app', 'key_1', 4)").execute(&pool).await.expect("connect");
        sqlx::query("DELETE FROM users WHERE id = 'member'").execute(&pool).await.expect("a user can be deleted");
        assert_eq!(count("SELECT COUNT(*) FROM cloud_team_members").await, 1, "the member's membership goes with them");
        assert_eq!(count("SELECT COUNT(*) FROM cloud_connect_keys").await, 0, "and their app connection");
        assert_eq!(count("SELECT COUNT(*) FROM cloud_team_shares").await, 1, "the owner's share stays");
    }
}
