//! Team and app connect retention (docs/teams.md, docs/app-connect.md § Codes), run by the
//! core's daily scheduler after its own sweep.
//!
//! A bounded sweep, at most 1000 rows per statement per run (two statements for the limits
//! table), that keeps everything still needed to answer "how much is left" on a team limit:
//! every `total`-interval ledger and the ledger of a custom schedule that has not reached its
//! first reset. Limits that point at an account the team no longer shares — or that no longer
//! exists — govern nothing and go with their ledger. Expired app connect codes go too.

use sqlx::PgPool;

use crate::time_utils::DAY_MS;

const SWEEP_LIMIT: i64 = 1000;

/// Sweeps aged team ledger rows, team limits that govern nothing any more and expired app
/// connect codes, in one transaction.
pub async fn sweep_team_ledgers_limits_and_connect_codes(db: &PgPool, now: i64) -> Result<(), sqlx::Error> {
    let mut tx = db.begin().await?;

    // A `total` interval has no window to roll over, so its ledger is its whole history and is
    // never swept (docs/teams.md).
    sqlx::query(
        "DELETE FROM cloud_team_requests WHERE id IN (
           SELECT r.id FROM cloud_team_requests r JOIN cloud_team_limits l ON l.id = r.limit_id
           WHERE r.created_at < $1 AND l.\"interval\" <> 'total'
             AND NOT (l.reset_anchor IS NOT NULL AND l.reset_anchor > $2 AND r.created_at >= l.period_start AND r.reset_generation = l.reset_generation)
           LIMIT $3
         )",
    )
    .bind(now - 90 * DAY_MS)
    .bind(now)
    .bind(SWEEP_LIMIT)
    .execute(&mut *tx)
    .await?;

    // Deleting an upstream account cascades its share but not the limits and caps that named
    // it: the core owns account deletion and Teams cannot hook it. The scope's account id is
    // the text after `account:` or `share:`, or between `model:` and the first slash. A share
    // only counts while its sharer is still a member, and a cap only while its author still
    // owns the account.
    sqlx::query(
        "DELETE FROM cloud_team_limits WHERE id IN (
           SELECT l.id FROM cloud_team_limits l
           WHERE (l.scope LIKE 'account:%' OR l.scope LIKE 'model:%' OR l.scope LIKE 'share:%')
             AND NOT EXISTS (
               SELECT 1 FROM cloud_team_shares s
               JOIN upstream_accounts a ON a.id = s.account_id
               JOIN cloud_team_members sm ON sm.team_id = s.team_id AND sm.user_id = a.user_id
               WHERE s.team_id = l.team_id AND s.account_id = CASE
                 WHEN l.scope LIKE 'account:%' THEN substr(l.scope, 9)
                 WHEN l.scope LIKE 'share:%' THEN substr(l.scope, 7)
                 ELSE substr(l.scope, 7, strpos(substr(l.scope, 7), '/') - 1)
               END
               AND (l.scope NOT LIKE 'share:%' OR a.user_id = l.member_user_id)
             )
           LIMIT $1
         )",
    )
    .bind(SWEEP_LIMIT)
    .execute(&mut *tx)
    .await?;

    // A `pool:` row whose sharer has left the team governs nothing; leaving deletes them, and
    // this catches any that outlived a membership some other way (docs/teams.md § Data). The
    // sharer is the text after `pool:` up to the first slash.
    sqlx::query(
        "DELETE FROM cloud_team_limits WHERE id IN (
           SELECT l.id FROM cloud_team_limits l
           WHERE l.scope LIKE 'pool:%'
             AND NOT EXISTS (
               SELECT 1 FROM cloud_team_members sm WHERE sm.team_id = l.team_id AND sm.user_id = split_part(substr(l.scope, 6), '/', 1)
             )
           LIMIT $1
         )",
    )
    .bind(SWEEP_LIMIT)
    .execute(&mut *tx)
    .await?;

    // App connect codes live 60 seconds; once expired, used or not, they can never be exchanged
    // (docs/app-connect.md § Codes).
    sqlx::query("DELETE FROM cloud_connect_codes WHERE code_hash IN (SELECT code_hash FROM cloud_connect_codes WHERE expires_at <= $1 LIMIT $2)")
        .bind(now)
        .bind(SWEEP_LIMIT)
        .execute(&mut *tx)
        .await?;

    tx.commit().await
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::teams::limits::{requests_used, reserve, LimitInput, LimitInterval, LimitKind};
    use crate::teams::store::{create_team, list_limits, set_limits};
    use crate::test_support::{test_pool, seed_account, seed_user, skip_without_db};
    use crate::time_utils::utc_ms;

    fn now_ms() -> i64 {
        utc_ms(2026, 8, 11, 0, 0, 0, 0)
    }

    async fn ids(pool: &PgPool, sql: &str) -> Vec<String> {
        sqlx::query_scalar(sql).fetch_all(pool).await.expect("query")
    }

    #[tokio::test]
    async fn sweeps_account_limits_and_caps_whose_account_is_gone_or_no_longer_shared() {
        let Some(pool) = test_pool().await else { return skip_without_db() };
        let now = now_ms();
        for user in ["a", "b", "c", "gone"] {
            seed_user(&pool, user).await;
        }
        // b owns the team; a and c are members; `gone` left, but their share row survived.
        sqlx::raw_sql(
            "INSERT INTO cloud_teams (id, owner_user_id, name, created_at) VALUES ('team2', 'b', 'Kano', 1);
             INSERT INTO cloud_team_members (team_id, user_id, role, joined_at) VALUES ('team2', 'b', 'owner', 1), ('team2', 'a', 'member', 1), ('team2', 'c', 'member', 1)",
        )
        .execute(&pool)
        .await
        .expect("seed team");
        for id in ["acct_live", "acct_dropped", "acct_gone"] {
            seed_account(&pool, id, "b", "claude-code", id, 0, "2026-01-01T00:00:00.000Z").await;
        }
        seed_account(&pool, "acct_c", "c", "codex", "Member's", 0, "2026-01-01T00:00:00.000Z").await;
        seed_account(&pool, "acct_left", "gone", "codex", "Former member's", 0, "2026-01-01T00:00:00.000Z").await;
        // acct_dropped exists but was un-shared; acct_gone is deleted, which cascades its
        // share away but not the limits that named it.
        sqlx::query(
            "INSERT INTO cloud_team_shares (team_id, account_id, created_at) VALUES
             ('team2', 'acct_live', $1), ('team2', 'acct_gone', $1), ('team2', 'acct_c', $1), ('team2', 'acct_left', $1)",
        )
        .bind(now)
        .execute(&pool)
        .await
        .expect("seed shares");
        sqlx::query(
            "INSERT INTO cloud_team_limits (id, team_id, member_user_id, scope, kind, \"interval\", ceiling) VALUES
             ('keep-team', 'team2', 'a', 'team', 'requests', 'daily', 10),
             ('keep-provider', 'team2', 'a', 'provider:claude-code', 'requests', 'daily', 10),
             ('keep-account', 'team2', 'a', 'account:acct_live', 'requests', 'daily', 10),
             ('keep-model', 'team2', 'a', 'model:acct_live/claude-sonnet-4', 'usd', 'daily', 10),
             ('keep-member-share', 'team2', 'a', 'account:acct_c', 'requests', 'daily', 10),
             ('keep-cap', 'team2', 'c', 'share:acct_c', 'requests', 'daily', 10),
             ('drop-account', 'team2', 'a', 'account:acct_dropped', 'requests', 'daily', 10),
             ('drop-model', 'team2', 'a', 'model:acct_dropped/claude-sonnet-4', 'requests', 'total', 10),
             ('drop-deleted', 'team2', 'a', 'account:acct_gone', 'requests', 'daily', 10),
             ('drop-cap-unshared', 'team2', 'b', 'share:acct_dropped', 'usd', 'daily', 10),
             ('drop-cap-foreign', 'team2', 'a', 'share:acct_c', 'usd', 'daily', 10),
             ('drop-left', 'team2', 'a', 'account:acct_left', 'requests', 'daily', 10)",
        )
        .execute(&pool)
        .await
        .expect("seed limits");
        sqlx::query(
            "INSERT INTO cloud_team_requests (id, limit_id, member_user_id, window_start, state, created_at)
             VALUES ('led-keep', 'keep-account', 'a', 0, 'consumed', $1), ('led-drop', 'drop-account', 'a', 0, 'consumed', $1)",
        )
        .bind(now)
        .execute(&pool)
        .await
        .expect("seed ledger");
        sqlx::query("DELETE FROM upstream_accounts WHERE id = 'acct_gone'").execute(&pool).await.expect("delete account");

        sweep_team_ledgers_limits_and_connect_codes(&pool, now).await.expect("sweep");
        // A cap survives only on a live share and only while its author owns the account; a
        // share whose sharer left keeps nothing.
        assert_eq!(
            ids(&pool, "SELECT id FROM cloud_team_limits ORDER BY id").await,
            ["keep-account", "keep-cap", "keep-member-share", "keep-model", "keep-provider", "keep-team"]
        );
        assert_eq!(ids(&pool, "SELECT id FROM cloud_team_requests ORDER BY id").await, ["led-keep"]);
    }

    #[tokio::test]
    async fn sweeps_aged_team_reservations_but_never_a_total_interval_ledger() {
        let Some(pool) = test_pool().await else { return skip_without_db() };
        let now = now_ms();
        seed_user(&pool, "a").await;
        seed_user(&pool, "b").await;
        sqlx::raw_sql(
            "INSERT INTO cloud_teams (id, owner_user_id, name, created_at) VALUES ('team', 'a', 'Kano', 1);
             INSERT INTO cloud_team_members (team_id, user_id, role, joined_at) VALUES ('team', 'a', 'owner', 1), ('team', 'b', 'member', 1)",
        )
        .execute(&pool)
        .await
        .expect("seed team");
        seed_account(&pool, "acct_1", "a", "claude-code", "One", 0, "2026-01-01T00:00:00.000Z").await;
        sqlx::query("INSERT INTO cloud_team_shares (team_id, account_id, created_at) VALUES ('team', 'acct_1', $1)")
            .bind(now)
            .execute(&pool)
            .await
            .expect("seed share");
        sqlx::query(
            "INSERT INTO cloud_team_limits (id, team_id, member_user_id, scope, kind, \"interval\", ceiling) VALUES
             ('daily', 'team', 'b', 'team', 'requests', 'daily', 10),
             ('forever', 'team', 'b', 'account:acct_1', 'requests', 'total', 10)",
        )
        .execute(&pool)
        .await
        .expect("seed limits");
        let old = now - 120 * DAY_MS;
        sqlx::query(
            "INSERT INTO cloud_team_requests (id, limit_id, member_user_id, window_start, state, created_at) VALUES
             ('aged-daily', 'daily', 'b', 0, 'consumed', $1),
             ('recent-daily', 'daily', 'b', 0, 'consumed', $2),
             ('aged-total', 'forever', 'b', 0, 'consumed', $1)",
        )
        .bind(old)
        .bind(now)
        .execute(&pool)
        .await
        .expect("seed ledger");
        sweep_team_ledgers_limits_and_connect_codes(&pool, now).await.expect("sweep");
        assert_eq!(
            ids(&pool, "SELECT id FROM cloud_team_requests WHERE limit_id IN ('daily', 'forever') ORDER BY id").await,
            ["aged-total", "recent-daily"]
        );
    }

    #[tokio::test]
    async fn retains_a_custom_schedules_current_ledger_until_its_first_reset() {
        let Some(pool) = test_pool().await else { return skip_without_db() };
        let now = now_ms();
        seed_user(&pool, "owner").await;
        seed_user(&pool, "member").await;
        let team = create_team(&pool, "owner", "Team", now).await.expect("create").expect("team");
        sqlx::query("INSERT INTO cloud_team_members (team_id, user_id, role, joined_at) VALUES ($1, 'member', 'member', $2)")
            .bind(&team.id)
            .bind(now)
            .execute(&pool)
            .await
            .expect("add member");
        let input = LimitInput {
            id: None,
            revision: None,
            reset_at: Some(Some(now + 150 * DAY_MS)),
            utc_offset_minutes: None,
            scope: "pool:owner".into(),
            kind: LimitKind::Requests,
            interval: LimitInterval::Weekly,
            ceiling: 4.0,
        };
        set_limits(&pool, &team.id, "owner", "member", &[input], now, &[]).await.expect("set limits");
        let rows = list_limits(&pool, &team.id, Some("member")).await.expect("limits");
        let id = rows[0].id.clone();
        reserve(&pool, std::slice::from_ref(&id), "member", now).await.expect("reserve").expect("admitted");

        sweep_team_ledgers_limits_and_connect_codes(&pool, now + 120 * DAY_MS).await.expect("sweep");
        assert_eq!(requests_used(&pool, std::slice::from_ref(&id), now + 120 * DAY_MS).await.expect("used").get(&id), Some(&1));
        sweep_team_ledgers_limits_and_connect_codes(&pool, now + 200 * DAY_MS).await.expect("sweep");
        let remaining: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM cloud_team_requests").fetch_one(&pool).await.expect("count");
        assert_eq!(remaining, 0);
    }

    #[tokio::test]
    async fn sweeps_expired_connect_codes_and_keeps_live_ones() {
        let Some(pool) = test_pool().await else { return skip_without_db() };
        let now = now_ms();
        seed_user(&pool, "a").await;
        sqlx::query(
            "INSERT INTO cloud_connect_codes (code_hash, user_id, client_id, redirect_uri, code_challenge, created_at, expires_at, used_at) VALUES
             ('expired', 'a', 'example-app', 'https://app.test/cb', 'c', $1, $2, NULL),
             ('used-expired', 'a', 'example-app', 'https://app.test/cb', 'c', $1, $2, $1),
             ('live', 'a', 'example-app', 'https://app.test/cb', 'c', $3, $4, NULL)",
        )
        .bind(now - 120_000)
        .bind(now - 60_000)
        .bind(now)
        .bind(now + 60_000)
        .execute(&pool)
        .await
        .expect("seed codes");
        sweep_team_ledgers_limits_and_connect_codes(&pool, now).await.expect("sweep");
        assert_eq!(ids(&pool, "SELECT code_hash FROM cloud_connect_codes").await, ["live"]);
    }
}
