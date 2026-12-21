//! Team, member, invite, share and limit storage (docs/teams.md § Data). The viewer's order
//! of borrowed rows is written by `pool.rs`; this module only drops it with the share.
//!
//! One team per user is enforced by the schema's UNIQUE columns; the callers turn the
//! resulting constraint failure into a 409. Every read re-checks that a shared account still
//! belongs to a current member of the team (its sharer), so an account that changed hands, or
//! whose sharer left, stops being lent out without any cleanup pass.

use std::collections::HashMap;

use kano_proxy_core::ids::new_id;
use kano_proxy_core::providers::{ProviderId, PROVIDERS};
use sqlx::{PgConnection, PgPool, Row};

use super::limits::{parse_scope, pool_scope, scope_pool, share_scope, LimitInput, LimitInterval, LimitRow, ShareRef, TeamFacts, SELECT_LIMIT_COLUMNS, SHARE_SCOPE_PREFIX};
use super::windows::{limit_window, WindowSpec};

/// The join that makes a share live: its account's owner — the sharer — is a current member
/// of the share's team. `s` is `cloud_team_shares`, `a` its `upstream_accounts` row.
pub(super) const SHARER_IS_MEMBER: &str = "JOIN cloud_team_members sm ON sm.team_id = s.team_id AND sm.user_id = a.user_id";

/// The condition that makes a share lendable: its sharer has not turned it off (docs/teams.md
/// § Scope). `s` is `cloud_team_shares`.
pub(super) const SHARE_IS_ON: &str =
    "NOT EXISTS (SELECT 1 FROM cloud_team_share_off_periods op WHERE op.account_id = s.account_id AND op.on_at IS NULL)";

const INVITE_TTL_MS: i64 = 30 * 86_400_000;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TeamRow {
    pub id: String,
    pub owner_user_id: String,
    pub name: String,
    pub created_at: i64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MemberRow {
    pub user_id: String,
    pub role: String,
    pub email: String,
    pub name: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ShareRow {
    pub account_id: String,
    /// The builtin provider id, or the endpoint's or CLI provider's slug.
    pub provider: String,
    pub label: Option<String>,
    pub custom_label: Option<String>,
    pub created_at: i64,
    pub sharer_user_id: String,
    pub sharer_name: Option<String>,
    pub sharer_email: String,
    /// `Some` for a share that holds a slug: a custom endpoint or a CLI provider.
    pub endpoint: Option<SharedEndpoint>,
    /// Another share of the team holds this slug too, so neither is reachable.
    pub prefix_taken: bool,
    /// When its sharer turned it off; `None` while it is on (docs/teams.md § Scope). An off
    /// share is lent to nobody but still holds its slug and everything that names it.
    pub off_since: Option<i64>,
    /// Public: every teammate may use it without a row; otherwise (Restricted) only a teammate
    /// one of whose rows in its pool covers it (docs/teams.md § Limits "Access").
    pub public: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SharedEndpoint {
    pub name: String,
    /// A CLI provider rather than a custom endpoint. Both hold their slug alike; only what
    /// lends them differs (`list_shared_cli` or `list_shared_custom`).
    pub cli: bool,
}

impl ShareRow {
    /// The sharer's name, or their email when they have none.
    pub fn sharer_label(&self) -> String {
        user_label(self.sharer_name.clone(), &self.sharer_email)
    }

    /// Same display fallback as the core provider accounts route; an endpoint reads as its name.
    pub fn display_label(&self) -> String {
        if let Some(endpoint) = &self.endpoint {
            return endpoint.name.clone();
        }
        self.custom_label
            .clone()
            .filter(|v| !v.is_empty())
            .or_else(|| self.label.clone().filter(|v| !v.is_empty()))
            .unwrap_or_else(|| self.account_id.clone())
    }

    pub fn share_ref(&self) -> ShareRef {
        ShareRef { account_id: self.account_id.clone(), sharer_user_id: self.sharer_user_id.clone() }
    }
}

pub fn user_label(name: Option<String>, email: &str) -> String {
    name.filter(|name| !name.is_empty()).unwrap_or_else(|| email.to_string())
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InviteRow {
    pub id: String,
    pub email: String,
    pub expires_at: i64,
}

/// An invitation as its recipient sees it, before they belong to any team.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InvitationRow {
    pub id: String,
    pub team_name: String,
    pub owner_name: Option<String>,
    pub owner_email: String,
    pub created_at: i64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Membership {
    pub team: TeamRow,
    pub role: String,
}

impl Membership {
    pub fn is_owner(&self) -> bool {
        self.role == "owner"
    }
}

pub async fn membership(db: &PgPool, user_id: &str) -> Result<Option<Membership>, sqlx::Error> {
    let row = sqlx::query(
        "SELECT t.id, t.owner_user_id, t.name, t.created_at, m.role
         FROM cloud_team_members m JOIN cloud_teams t ON t.id = m.team_id WHERE m.user_id = $1",
    )
    .bind(user_id)
    .fetch_optional(db)
    .await?;
    Ok(row.map(|row| Membership {
        team: TeamRow {
            id: row.get("id"),
            owner_user_id: row.get("owner_user_id"),
            name: row.get("name"),
            created_at: row.get("created_at"),
        },
        role: row.get("role"),
    }))
}

/// `None` when the caller already owns or belongs to a team (the UNIQUE columns fail the
/// transaction, which is one atomic unit, so a losing race leaves no partial team).
pub async fn create_team(db: &PgPool, user_id: &str, name: &str, now: i64) -> Result<Option<TeamRow>, sqlx::Error> {
    let team = TeamRow { id: new_id(""), owner_user_id: user_id.to_string(), name: name.to_string(), created_at: now };
    let mut tx = db.begin().await?;
    let inserted = async {
        sqlx::query("INSERT INTO cloud_teams (id, owner_user_id, name, created_at) VALUES ($1, $2, $3, $4)")
            .bind(&team.id)
            .bind(&team.owner_user_id)
            .bind(&team.name)
            .bind(team.created_at)
            .execute(&mut *tx)
            .await?;
        sqlx::query("INSERT INTO cloud_team_members (team_id, user_id, role, joined_at) VALUES ($1, $2, 'owner', $3)")
            .bind(&team.id)
            .bind(user_id)
            .bind(now)
            .execute(&mut *tx)
            .await?;
        Ok::<(), sqlx::Error>(())
    }
    .await;
    match inserted {
        Ok(()) => {
            tx.commit().await?;
            Ok(Some(team))
        }
        Err(sqlx::Error::Database(error)) if error.is_unique_violation() => {
            tx.rollback().await?;
            Ok(None)
        }
        Err(error) => Err(error),
    }
}

pub async fn delete_team(db: &PgPool, team_id: &str) -> Result<(), sqlx::Error> {
    let mut tx = db.begin().await?;
    // Pool order references upstream_accounts, not the share, so drop the members' ordering
    // of these accounts before the shares cascade away.
    sqlx::query("DELETE FROM cloud_team_pool_order WHERE account_id IN (SELECT account_id FROM cloud_team_shares WHERE team_id = $1)")
        .bind(team_id)
        .execute(&mut *tx)
        .await?;
    sqlx::query("DELETE FROM cloud_teams WHERE id = $1").bind(team_id).execute(&mut *tx).await?;
    tx.commit().await
}

pub async fn list_members(db: &PgPool, team_id: &str) -> Result<Vec<MemberRow>, sqlx::Error> {
    let rows = sqlx::query(
        "SELECT m.user_id, m.role, u.email, u.name
         FROM cloud_team_members m JOIN users u ON u.id = m.user_id
         WHERE m.team_id = $1 ORDER BY (m.role = 'owner') DESC, m.joined_at",
    )
    .bind(team_id)
    .fetch_all(db)
    .await?;
    Ok(rows
        .into_iter()
        .map(|row| MemberRow {
            user_id: row.get("user_id"),
            role: row.get("role"),
            email: row.get("email"),
            name: row.get("name"),
        })
        .collect())
}

/// A member who leaves or is removed takes their shares with them — with everything a
/// withdrawn share drops — plus their own limit rows (caps included) and their ordering of the
/// team's shared accounts.
pub async fn remove_member(db: &PgPool, team_id: &str, user_id: &str) -> Result<(), sqlx::Error> {
    let mut tx = db.begin().await?;
    lock_team(&mut tx, team_id).await?;
    let theirs: Vec<String> = sqlx::query_scalar(
        "SELECT s.account_id FROM cloud_team_shares s JOIN upstream_accounts a ON a.id = s.account_id WHERE s.team_id = $1 AND a.user_id = $2",
    )
    .bind(team_id)
    .bind(user_id)
    .fetch_all(&mut *tx)
    .await?;
    drop_shares(&mut tx, team_id, &theirs).await?;
    sqlx::query("DELETE FROM cloud_team_pool_order WHERE user_id = $1 AND account_id IN (SELECT account_id FROM cloud_team_shares WHERE team_id = $2)")
        .bind(user_id)
        .bind(team_id)
        .execute(&mut *tx)
        .await?;
    sqlx::query("DELETE FROM cloud_team_limits WHERE team_id = $1 AND member_user_id = $2")
        .bind(team_id)
        .bind(user_id)
        .execute(&mut *tx)
        .await?;
    // The `pool:` rows they gave others; `account:`/`model:` ones went with their shares above.
    let pool = pool_scope(user_id);
    sqlx::query("DELETE FROM cloud_team_limits WHERE team_id = $1 AND (scope = $2 OR left(scope, length($3)) = $3)")
        .bind(team_id)
        .bind(&pool)
        .bind(format!("{pool}/"))
        .execute(&mut *tx)
        .await?;
    sqlx::query("DELETE FROM cloud_team_members WHERE team_id = $1 AND user_id = $2")
        .bind(team_id)
        .bind(user_id)
        .execute(&mut *tx)
        .await?;
    tx.commit().await
}

/// The team's live shares, newest first: every share whose account still belongs to a current
/// member, and is a builtin account, a custom endpoint or a CLI provider of that member. When
/// two or more shares came to hold one slug (an endpoint rename), every one of them is
/// `prefix_taken` and none resolves: no share wins the tie, so a rename can never take a teammate's prefix and
/// send their borrowers' traffic elsewhere (docs/teams.md § Scope).
pub async fn list_shares(db: &PgPool, team_id: &str) -> Result<Vec<ShareRow>, sqlx::Error> {
    let rows = sqlx::query(&format!(
        "SELECT s.account_id, s.created_at, s.access, a.provider, a.label, a.custom_label, a.user_id AS sharer_user_id,
                u.name AS sharer_name, u.email AS sharer_email, cp.name AS endpoint_name, clp.name AS cli_name, op.off_at AS off_since
         FROM cloud_team_shares s
         JOIN upstream_accounts a ON a.id = s.account_id
         {SHARER_IS_MEMBER}
         JOIN users u ON u.id = a.user_id
         LEFT JOIN custom_providers cp ON cp.user_id = a.user_id AND cp.slug = a.provider
         LEFT JOIN cli_providers clp ON clp.user_id = a.user_id AND clp.slug = a.provider
         LEFT JOIN cloud_team_share_off_periods op ON op.account_id = s.account_id AND op.on_at IS NULL
         WHERE s.team_id = $1 AND (a.provider = ANY($2) OR cp.id IS NOT NULL OR clp.id IS NOT NULL)
         ORDER BY s.created_at DESC, s.account_id"
    ))
    .bind(team_id)
    .bind(PROVIDERS.map(ProviderId::as_str).as_slice())
    .fetch_all(db)
    .await?;
    let mut shares: Vec<ShareRow> = rows
        .into_iter()
        .map(|row| {
            // The core keeps one slug per user across both kinds, so at most one name is set.
            let endpoint_name: Option<String> = row.get("endpoint_name");
            let cli_name: Option<String> = row.get("cli_name");
            let endpoint = match (endpoint_name, cli_name) {
                (Some(name), _) => Some(SharedEndpoint { name, cli: false }),
                (None, Some(name)) => Some(SharedEndpoint { name, cli: true }),
                (None, None) => None,
            };
            ShareRow {
                account_id: row.get("account_id"),
                provider: row.get("provider"),
                label: row.get("label"),
                custom_label: row.get("custom_label"),
                created_at: row.get("created_at"),
                sharer_user_id: row.get("sharer_user_id"),
                sharer_name: row.get("sharer_name"),
                sharer_email: row.get("sharer_email"),
                endpoint,
                prefix_taken: false,
                off_since: row.get("off_since"),
                public: row.get::<String, _>("access") == "public",
            }
        })
        .collect();
    let mut holders: HashMap<String, usize> = HashMap::new();
    for share in shares.iter().filter(|share| share.endpoint.is_some()) {
        *holders.entry(share.provider.clone()).or_default() += 1;
    }
    for share in shares.iter_mut().filter(|share| share.endpoint.is_some()) {
        share.prefix_taken = holders.get(&share.provider).is_some_and(|count| *count > 1);
    }
    Ok(shares)
}

/// [`TeamFacts`] from rows the caller already read.
pub fn team_facts(members: &[MemberRow], shares: &[ShareRow]) -> TeamFacts {
    TeamFacts {
        member_user_ids: members.iter().map(|member| member.user_id.clone()).collect(),
        shares: shares.iter().map(ShareRow::share_ref).collect(),
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ShareConflict {
    /// The caller's account whose slug is taken.
    pub account_id: String,
    pub slug: String,
    pub shared_by_user_id: String,
    pub shared_by_label: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ShareRejection {
    /// Not on this team (any more).
    NotMember,
    NotOwned,
    /// An account whose provider is neither builtin, nor an endpoint, nor a CLI provider.
    NotShareable,
    /// Another member's share already holds the slug of an endpoint or CLI provider the caller adds.
    Conflicts(Vec<ShareConflict>),
}

/// Every share, membership-removal and limit write of a team serializes on its team row, so
/// the slug check in [`set_shares`] and its insert can never interleave with another member's.
///
/// Lock order: this team row first, then share and limit rows. Every path that takes both
/// takes them in that order, so a withdrawal (team row, then the share row it deletes) and a
/// cap write (which locks that share row) cannot each hold the lock the other waits on.
/// `NO KEY UPDATE` rather than `UPDATE`: the foreign-key checks of concurrent inserts that
/// reference the team (members, limits, shares) take `KEY SHARE`, which it does not block.
async fn lock_team(conn: &mut PgConnection, team_id: &str) -> Result<bool, sqlx::Error> {
    let locked: Option<String> =
        sqlx::query_scalar("SELECT id FROM cloud_teams WHERE id = $1 FOR NO KEY UPDATE").bind(team_id).fetch_optional(&mut *conn).await?;
    Ok(locked.is_some())
}

/// Replaces the sharer's own share list in the team; other members' shares are untouched. A
/// rejection saves nothing.
pub async fn set_shares(db: &PgPool, team_id: &str, sharer_user_id: &str, account_ids: &[String], now: i64) -> Result<Option<ShareRejection>, sqlx::Error> {
    let mut wanted: Vec<String> = Vec::new();
    for id in account_ids {
        if !wanted.contains(id) {
            wanted.push(id.clone());
        }
    }
    let mut tx = db.begin().await?;
    let member: Option<String> = if lock_team(&mut tx, team_id).await? {
        sqlx::query_scalar("SELECT user_id FROM cloud_team_members WHERE team_id = $1 AND user_id = $2")
            .bind(team_id)
            .bind(sharer_user_id)
            .fetch_optional(&mut *tx)
            .await?
    } else {
        None
    };
    if member.is_none() {
        return Ok(Some(ShareRejection::NotMember));
    }
    let mut endpoints: HashMap<String, String> = HashMap::new();
    if !wanted.is_empty() {
        let owned = sqlx::query(
            "SELECT a.id, a.provider, (cp.id IS NOT NULL OR clp.id IS NOT NULL) AS endpoint FROM upstream_accounts a
             LEFT JOIN custom_providers cp ON cp.user_id = a.user_id AND cp.slug = a.provider
             LEFT JOIN cli_providers clp ON clp.user_id = a.user_id AND clp.slug = a.provider
             WHERE a.user_id = $1 AND a.id = ANY($2)",
        )
        .bind(sharer_user_id)
        .bind(&wanted)
        .fetch_all(&mut *tx)
        .await?;
        if owned.len() != wanted.len() {
            return Ok(Some(ShareRejection::NotOwned));
        }
        for row in &owned {
            let provider: String = row.get("provider");
            if row.get::<bool, _>("endpoint") {
                endpoints.insert(row.get("id"), provider);
            } else if ProviderId::parse(&provider).is_none() {
                return Ok(Some(ShareRejection::NotShareable));
            }
        }
    }
    let current: Vec<String> = sqlx::query_scalar(
        "SELECT s.account_id FROM cloud_team_shares s JOIN upstream_accounts a ON a.id = s.account_id WHERE s.team_id = $1 AND a.user_id = $2",
    )
    .bind(team_id)
    .bind(sharer_user_id)
    .fetch_all(&mut *tx)
    .await?;
    let added: Vec<&String> = wanted.iter().filter(|id| !current.contains(id)).collect();

    // Only an endpoint or CLI provider the caller adds is checked: a share they already hold keeps its place
    // even when a teammate's later rename landed on its slug (that one reads `prefix_taken`).
    let added_slugs: Vec<String> = added.iter().filter_map(|id| endpoints.get(*id).cloned()).collect();
    if !added_slugs.is_empty() {
        let holders = sqlx::query(&format!(
            "SELECT a.provider AS slug, a.user_id, u.name, u.email FROM cloud_team_shares s
             JOIN upstream_accounts a ON a.id = s.account_id {SHARER_IS_MEMBER} JOIN users u ON u.id = a.user_id
             WHERE s.team_id = $1 AND a.user_id <> $2 AND a.provider = ANY($3)
             ORDER BY s.created_at, s.account_id"
        ))
        .bind(team_id)
        .bind(sharer_user_id)
        .bind(&added_slugs)
        .fetch_all(&mut *tx)
        .await?;
        let mut conflicts: Vec<ShareConflict> = Vec::new();
        for id in &added {
            let Some(slug) = endpoints.get(*id) else { continue };
            if let Some(holder) = holders.iter().find(|row| row.get::<String, _>("slug") == *slug) {
                conflicts.push(ShareConflict {
                    account_id: (*id).clone(),
                    slug: slug.clone(),
                    shared_by_user_id: holder.get("user_id"),
                    shared_by_label: user_label(holder.get("name"), &holder.get::<String, _>("email")),
                });
            }
        }
        if !conflicts.is_empty() {
            return Ok(Some(ShareRejection::Conflicts(conflicts)));
        }
    }

    let removed: Vec<String> = current.iter().filter(|id| !wanted.contains(id)).cloned().collect();
    drop_shares(&mut tx, team_id, &removed).await?;
    for account_id in added {
        sqlx::query("INSERT INTO cloud_team_shares (team_id, account_id, created_at) VALUES ($1, $2, $3) ON CONFLICT DO NOTHING")
            .bind(team_id)
            .bind(account_id)
            .bind(now)
            .execute(&mut *tx)
            .await?;
    }
    tx.commit().await?;
    Ok(None)
}

/// The sharer withdraws, or the team owner removes, one share. `false` when the team does not
/// share that account.
pub async fn withdraw_share(db: &PgPool, team_id: &str, account_id: &str) -> Result<bool, sqlx::Error> {
    let mut tx = db.begin().await?;
    lock_team(&mut tx, team_id).await?;
    let shared: Option<String> = sqlx::query_scalar("SELECT account_id FROM cloud_team_shares WHERE team_id = $1 AND account_id = $2")
        .bind(team_id)
        .bind(account_id)
        .fetch_optional(&mut *tx)
        .await?;
    if shared.is_none() {
        return Ok(false);
    }
    drop_shares(&mut tx, team_id, &[account_id.to_string()]).await?;
    tx.commit().await?;
    Ok(true)
}

/// The sharer turns a share on or off (docs/teams.md § Scope). Off opens a period, on closes
/// the open one; either is a no-op when the share is already there, so an off share keeps its
/// first `off_at`. Holds the team row like the other share writes, so it cannot land on a share
/// a withdrawal is removing. `false` when the team does not share that account.
pub async fn set_sharing(db: &PgPool, team_id: &str, account_id: &str, on: bool, now: i64) -> Result<bool, sqlx::Error> {
    let mut tx = db.begin().await?;
    lock_team(&mut tx, team_id).await?;
    let shared: Option<String> = sqlx::query_scalar("SELECT account_id FROM cloud_team_shares WHERE team_id = $1 AND account_id = $2")
        .bind(team_id)
        .bind(account_id)
        .fetch_optional(&mut *tx)
        .await?;
    if shared.is_none() {
        return Ok(false);
    }
    if on {
        // `now` was read before the lock, so an off write that read a later clock may have
        // committed first; a period never ends before it began.
        sqlx::query("UPDATE cloud_team_share_off_periods SET on_at = GREATEST(off_at, $2) WHERE account_id = $1 AND on_at IS NULL")
            .bind(account_id)
            .bind(now)
            .execute(&mut *tx)
            .await?;
    } else {
        sqlx::query(
            "INSERT INTO cloud_team_share_off_periods (account_id, off_at) VALUES ($1, $2)
             ON CONFLICT (account_id) WHERE on_at IS NULL DO NOTHING",
        )
        .bind(account_id)
        .bind(now)
        .execute(&mut *tx)
        .await?;
    }
    tx.commit().await?;
    Ok(true)
}

/// The sharer makes a share Public or Restricted (docs/teams.md § Limits "Access"), under the
/// team row like the other share writes. Idempotent. `false` when the team does not share that
/// account.
pub async fn set_access(db: &PgPool, team_id: &str, account_id: &str, public: bool) -> Result<bool, sqlx::Error> {
    let mut tx = db.begin().await?;
    lock_team(&mut tx, team_id).await?;
    let affected = sqlx::query("UPDATE cloud_team_shares SET access = $3 WHERE team_id = $1 AND account_id = $2")
        .bind(team_id)
        .bind(account_id)
        .bind(if public { "public" } else { "restricted" })
        .execute(&mut *tx)
        .await?
        .rows_affected();
    tx.commit().await?;
    Ok(affected == 1)
}

/// Un-shares these accounts and drops what only made sense while they were shared: everyone's
/// pool-order rows for them, and every `account:`/`model:` limit and `share:` cap naming them —
/// which would otherwise govern nothing and keep showing a stale remaining allowance — ledger
/// and all through the cascade (docs/teams.md § Data). The caller holds the team row (see
/// `lock_team`), so no cap write can interleave.
async fn drop_shares(conn: &mut PgConnection, team_id: &str, account_ids: &[String]) -> Result<(), sqlx::Error> {
    if account_ids.is_empty() {
        return Ok(());
    }
    sqlx::query("DELETE FROM cloud_team_shares WHERE team_id = $1 AND account_id = ANY($2)")
        .bind(team_id)
        .bind(account_ids)
        .execute(&mut *conn)
        .await?;
    // Pool order references upstream_accounts, not the share.
    sqlx::query("DELETE FROM cloud_team_pool_order WHERE account_id = ANY($1)").bind(account_ids).execute(&mut *conn).await?;
    let orphans = orphan_limits(&mut *conn, team_id, account_ids).await?;
    if !orphans.is_empty() {
        sqlx::query("DELETE FROM cloud_team_limits WHERE id = ANY($1)").bind(&orphans).execute(&mut *conn).await?;
    }
    Ok(())
}

/// The team's `account:`/`model:`/`share:` limit rows that point at one of these accounts.
/// Scopes are parsed here rather than matched with SQL `LIKE`, whose `_` wildcard would also
/// match a neighbouring account id.
async fn orphan_limits(conn: &mut PgConnection, team_id: &str, account_ids: &[String]) -> Result<Vec<String>, sqlx::Error> {
    let rows = sqlx::query("SELECT id, scope FROM cloud_team_limits WHERE team_id = $1").bind(team_id).fetch_all(&mut *conn).await?;
    Ok(rows
        .into_iter()
        .filter_map(|row| {
            let scope: String = row.get("scope");
            let account = parse_scope(&scope).and_then(|scope| scope.account_id().map(str::to_string));
            match account {
                Some(account) if account_ids.contains(&account) => Some(row.get::<String, _>("id")),
                _ => None,
            }
        })
        .collect())
}

pub async fn list_invites(db: &PgPool, team_id: &str) -> Result<Vec<InviteRow>, sqlx::Error> {
    let rows = sqlx::query(
        "SELECT id, email, expires_at FROM cloud_team_invites
         WHERE team_id = $1 AND accepted_by IS NULL ORDER BY created_at DESC",
    )
    .bind(team_id)
    .fetch_all(db)
    .await?;
    Ok(rows
        .into_iter()
        .map(|row| InviteRow { id: row.get("id"), email: row.get("email"), expires_at: row.get("expires_at") })
        .collect())
}

/// Live invitations addressed to this email, for a caller with no team.
pub async fn list_invitations(db: &PgPool, email: &str, now: i64) -> Result<Vec<InvitationRow>, sqlx::Error> {
    let rows = sqlx::query(
        "SELECT i.id, i.created_at, t.name AS team_name, u.name AS owner_name, u.email AS owner_email
         FROM cloud_team_invites i JOIN cloud_teams t ON t.id = i.team_id JOIN users u ON u.id = t.owner_user_id
         WHERE lower(i.email) = $1 AND i.accepted_by IS NULL AND i.expires_at > $2 ORDER BY i.created_at DESC",
    )
    .bind(email)
    .bind(now)
    .fetch_all(db)
    .await?;
    Ok(rows
        .into_iter()
        .map(|row| InvitationRow {
            id: row.get("id"),
            team_name: row.get("team_name"),
            owner_name: row.get("owner_name"),
            owner_email: row.get("owner_email"),
            created_at: row.get("created_at"),
        })
        .collect())
}

/// `false` when that email already has a live invitation to this team or already belongs to
/// it. `UNIQUE (team_id, email)` keeps one row per invitee, so an invitation that expired or
/// was accepted (by someone who has since left) is replaced in place. Both checks live inside
/// the one write, so an acceptance racing a re-invitation can never leave a member with a
/// pending invitation.
pub async fn create_invite(db: &PgPool, team_id: &str, email: &str, now: i64) -> Result<bool, sqlx::Error> {
    const NOT_A_MEMBER: &str =
        "NOT EXISTS (SELECT 1 FROM cloud_team_members m JOIN users u ON u.id = m.user_id WHERE m.team_id = $2 AND lower(u.email) = $3)";
    let sql = format!(
        "INSERT INTO cloud_team_invites (id, team_id, email, created_at, expires_at)
         SELECT $1::text, $2::text, $3::text, $4::bigint, $5::bigint WHERE {NOT_A_MEMBER}
         ON CONFLICT (team_id, email) DO UPDATE SET id = excluded.id, created_at = excluded.created_at,
           expires_at = excluded.expires_at, accepted_by = NULL
         WHERE (cloud_team_invites.accepted_by IS NOT NULL OR cloud_team_invites.expires_at <= $6) AND {NOT_A_MEMBER}"
    );
    let affected = sqlx::query(&sql)
        .bind(new_id(""))
        .bind(team_id)
        .bind(email)
        .bind(now)
        .bind(now + INVITE_TTL_MS)
        .bind(now)
        .execute(db)
        .await?
        .rows_affected();
    Ok(affected > 0)
}

/// The team owner revokes (`team_id`), or the invitee declines (`email`).
pub async fn delete_invite(db: &PgPool, invite_id: &str, team_id: Option<&str>, email: &str) -> Result<bool, sqlx::Error> {
    let affected = sqlx::query("DELETE FROM cloud_team_invites WHERE id = $1 AND (team_id = $2 OR lower(email) = $3)")
        .bind(invite_id)
        .bind(team_id)
        .bind(email)
        .execute(db)
        .await?
        .rows_affected();
    Ok(affected > 0)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum JoinResult {
    Joined,
    NotFound,
    Conflict,
}

/// The signed-in Google account's lowercased email must match the invitation.
///
/// The invitation is claimed inside the transaction, which checks every condition, and the
/// membership row is inserted from the invite row itself, guarded on the claim this call just
/// made — so an invitation revoked, expired or accepted in between leaves no membership behind.
/// A caller who already belongs to a team trips the UNIQUE on `cloud_team_members.user_id`,
/// which rolls the whole transaction back.
pub async fn join_team(db: &PgPool, user_id: &str, user_email: &str, invite_id: &str, now: i64) -> Result<JoinResult, sqlx::Error> {
    let email = user_email.trim().to_lowercase();
    let mut tx = db.begin().await?;
    let claimed = sqlx::query(
        "UPDATE cloud_team_invites SET accepted_by = $1 WHERE id = $2 AND lower(email) = $3 AND accepted_by IS NULL AND expires_at > $4",
    )
    .bind(user_id)
    .bind(invite_id)
    .bind(&email)
    .bind(now)
    .execute(&mut *tx)
    .await?
    .rows_affected();
    if claimed != 1 {
        tx.rollback().await?;
        return Ok(JoinResult::NotFound);
    }
    let joined = sqlx::query(
        "INSERT INTO cloud_team_members (team_id, user_id, role, joined_at)
         SELECT i.team_id, $1, 'member', $2 FROM cloud_team_invites i WHERE i.id = $3 AND i.accepted_by = $1",
    )
    .bind(user_id)
    .bind(now)
    .bind(invite_id)
    .execute(&mut *tx)
    .await;
    match joined {
        Ok(result) if result.rows_affected() == 1 => {
            tx.commit().await?;
            Ok(JoinResult::Joined)
        }
        Ok(_) => {
            tx.rollback().await?;
            Ok(JoinResult::Conflict)
        }
        Err(sqlx::Error::Database(error)) if error.is_unique_violation() => {
            tx.rollback().await?;
            Ok(JoinResult::Conflict)
        }
        Err(error) => Err(error),
    }
}

/// Member limit rows — what the team owner writes. A cap is not part of any member's limit
/// list, so `share:` rows are left out (see [`list_caps`]).
pub async fn list_limits(db: &PgPool, team_id: &str, member_user_id: Option<&str>) -> Result<Vec<LimitRow>, sqlx::Error> {
    let rows = match member_user_id {
        Some(member) => {
            sqlx::query(&format!(
                "SELECT {SELECT_LIMIT_COLUMNS} FROM cloud_team_limits WHERE team_id = $1 AND member_user_id = $2 AND scope NOT LIKE $3
                 ORDER BY scope, kind"
            ))
            .bind(team_id)
            .bind(member)
            .bind(cap_pattern())
            .fetch_all(db)
            .await?
        }
        None => {
            sqlx::query(&format!(
                "SELECT {SELECT_LIMIT_COLUMNS} FROM cloud_team_limits WHERE team_id = $1 AND scope NOT LIKE $2 ORDER BY member_user_id, scope, kind"
            ))
            .bind(team_id)
            .bind(cap_pattern())
            .fetch_all(db)
            .await?
        }
    };
    rows.iter().map(LimitRow::from_row).collect()
}

/// `LIKE` pattern of every cap scope; the prefix has no `_` or `%` of its own.
fn cap_pattern() -> String {
    format!("{SHARE_SCOPE_PREFIX}%")
}

/// Every cap in the team (docs/teams.md § Share caps), each under its sharer's member id.
pub async fn list_caps(db: &PgPool, team_id: &str) -> Result<Vec<LimitRow>, sqlx::Error> {
    sqlx::query(&format!("SELECT {SELECT_LIMIT_COLUMNS} FROM cloud_team_limits WHERE team_id = $1 AND scope LIKE $2 ORDER BY scope, kind"))
        .bind(team_id)
        .bind(cap_pattern())
        .fetch_all(db)
        .await?
        .iter()
        .map(LimitRow::from_row)
        .collect()
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LimitVersion {
    pub id: String,
    pub revision: i32,
}

#[derive(Debug, thiserror::Error)]
pub enum SetLimitsError {
    #[error("Limits changed. Refresh and try again.")]
    Conflict,
    #[error("Choose a future reset time.")]
    InvalidSchedule,
    /// A cap write for an account the sharer no longer shares with the team.
    #[error("That account is not shared with your team")]
    NotShared,
    /// A limit row outside the editor's own pool (docs/teams.md § Limits).
    #[error("A limit can only name your own pool and the accounts you share")]
    ForeignScope,
    #[error(transparent)]
    Db(#[from] sqlx::Error),
}

/// Replaces a member's limit rows **in the editor's pool** (never their caps, never another
/// pool's rows): every input must name the editor's pool, and only that pool's existing rows are
/// read, compared, kept or deleted, so two sharers editing one member never overwrite each other.
///
/// A row that survives the edit keeps its id, so its reservation ledger survives with it;
/// removed rows cascade. The edit is a compare-and-swap over every row's `revision`: the whole
/// list is read, checked and written inside one transaction that holds the team row, so two
/// concurrent full-list edits cannot both win and a stale deletion is refused rather than
/// silently applied.
pub async fn set_limits(
    db: &PgPool,
    team_id: &str,
    editor_user_id: &str,
    member_user_id: &str,
    limits: &[LimitInput],
    now: i64,
    expected: &[LimitVersion],
) -> Result<(), SetLimitsError> {
    write_limits(db, team_id, member_user_id, Target::Pool(editor_user_id), limits, now, expected).await
}

/// The rows of `member` in `editor`'s pool: what [`set_limits`] reads and compares.
pub async fn pool_limits(db: &PgPool, team_id: &str, editor_user_id: &str, member_user_id: &str) -> Result<Vec<LimitRow>, sqlx::Error> {
    let refs: Vec<ShareRef> = list_shares(db, team_id).await?.iter().map(ShareRow::share_ref).collect();
    Ok(list_limits(db, team_id, Some(member_user_id))
        .await?
        .into_iter()
        .filter(|row| parse_scope(&row.scope).is_some_and(|scope| scope_pool(&scope, &refs) == Some(editor_user_id)))
        .collect())
}

/// [`set_limits`] over whatever rows the member has now in that pool, for tests that only need the list.
#[cfg(test)]
pub async fn replace_limits(
    db: &PgPool,
    team_id: &str,
    editor_user_id: &str,
    member_user_id: &str,
    limits: &[LimitInput],
    now: i64,
) -> Result<(), SetLimitsError> {
    let current: Vec<LimitVersion> =
        pool_limits(db, team_id, editor_user_id, member_user_id).await?.into_iter().map(|row| LimitVersion { id: row.id, revision: row.revision }).collect();
    set_limits(db, team_id, editor_user_id, member_user_id, limits, now, &current).await
}

/// Which set of a member's rows one full-list write covers.
enum Target<'a> {
    /// Their limit rows in this sharer's pool.
    Pool(&'a str),
    /// The caps on this account of theirs.
    Caps(&'a str),
}

/// Replaces the caps on one share, with the same row, schedule and revision rules as
/// [`set_limits`]. Every input carries the `share:<account_id>` scope.
pub async fn set_caps(
    db: &PgPool,
    team_id: &str,
    sharer_user_id: &str,
    account_id: &str,
    caps: &[LimitInput],
    now: i64,
    expected: &[LimitVersion],
) -> Result<(), SetLimitsError> {
    write_limits(db, team_id, sharer_user_id, Target::Caps(account_id), caps, now, expected).await
}

/// One full-list write over either a member's limit rows in one pool or the caps on one of
/// their shares; every other row is never read, compared or touched.
async fn write_limits(
    db: &PgPool,
    team_id: &str,
    member_user_id: &str,
    target: Target<'_>,
    limits: &[LimitInput],
    now: i64,
    expected: &[LimitVersion],
) -> Result<(), SetLimitsError> {
    let mut tx = db.begin().await?;
    // The team row first, as every other team write takes it (see `lock_team`); it also
    // serializes two full-list edits of one member.
    lock_team(&mut tx, team_id).await?;
    let is_member: Option<String> = sqlx::query_scalar("SELECT user_id FROM cloud_team_members WHERE team_id = $1 AND user_id = $2")
        .bind(team_id)
        .bind(member_user_id)
        .fetch_optional(&mut *tx)
        .await?;
    if is_member.is_none() {
        return Err(SetLimitsError::Conflict);
    }
    let cap_account = match target {
        Target::Caps(account_id) => Some(account_id),
        Target::Pool(_) => None,
    };
    let cap_scope = cap_account.map(share_scope);
    if let Some(account_id) = cap_account {
        // Already ordered against a withdrawal by the team row; the share row lock is the
        // second lock, never the first, and keeps the check true until commit.
        let shared: Option<String> = sqlx::query_scalar(
            "SELECT s.account_id FROM cloud_team_shares s JOIN upstream_accounts a ON a.id = s.account_id
             WHERE s.team_id = $1 AND s.account_id = $2 AND a.user_id = $3 FOR UPDATE OF s",
        )
        .bind(team_id)
        .bind(account_id)
        .bind(member_user_id)
        .fetch_optional(&mut *tx)
        .await?;
        if shared.is_none() {
            return Err(SetLimitsError::NotShared);
        }
    }
    let existing: Vec<LimitRow> = sqlx::query(&format!(
        "SELECT {SELECT_LIMIT_COLUMNS} FROM cloud_team_limits WHERE team_id = $1 AND member_user_id = $2
           AND CASE WHEN $3::text IS NULL THEN scope NOT LIKE $4 ELSE scope = $3 END
         ORDER BY scope, kind"
    ))
    .bind(team_id)
    .bind(member_user_id)
    .bind(&cap_scope)
    .bind(cap_pattern())
    .fetch_all(&mut *tx)
    .await?
    .iter()
    .map(LimitRow::from_row)
    .collect::<Result<Vec<LimitRow>, _>>()?;
    // A pool write sees only that pool's rows, and every row it writes must be in that pool:
    // `pool:<editor>` scopes, or an account the editor currently shares with the team (read under
    // the team row, so a withdrawal cannot slip in between).
    let existing: Vec<LimitRow> = match target {
        Target::Caps(_) => existing,
        Target::Pool(editor) => {
            let refs: Vec<ShareRef> = sqlx::query(
                "SELECT s.account_id, a.user_id FROM cloud_team_shares s JOIN upstream_accounts a ON a.id = s.account_id
                 JOIN cloud_team_members sm ON sm.team_id = s.team_id AND sm.user_id = a.user_id WHERE s.team_id = $1",
            )
            .bind(team_id)
            .fetch_all(&mut *tx)
            .await?
            .iter()
            .map(|row| ShareRef { account_id: row.get("account_id"), sharer_user_id: row.get("user_id") })
            .collect();
            let in_pool = |scope: &str| parse_scope(scope).is_some_and(|scope| scope_pool(&scope, &refs) == Some(editor));
            if editor == member_user_id || limits.iter().any(|input| !in_pool(&input.scope)) {
                return Err(SetLimitsError::ForeignScope);
            }
            existing.into_iter().filter(|row| in_pool(&row.scope)).collect()
        }
    };

    if expected.len() != existing.len()
        || existing.iter().any(|row| !expected.iter().any(|v| v.id == row.id && v.revision == row.revision))
    {
        return Err(SetLimitsError::Conflict);
    }

    struct Write<'a> {
        input: &'a LimitInput,
        old: Option<&'a LimitRow>,
        anchor: Option<i64>,
        offset: i32,
        start: Option<i64>,
        id: String,
    }

    let mut writes: Vec<Write<'_>> = Vec::with_capacity(limits.len());
    for input in limits {
        let old = match &input.id {
            Some(id) => existing.iter().find(|row| &row.id == id),
            None => existing.iter().find(|row| row.scope == input.scope && row.kind == input.kind),
        };
        if input.id.is_some() {
            let Some(old) = old else { return Err(SetLimitsError::Conflict) };
            if old.scope != input.scope || old.kind != input.kind || input.revision != Some(old.revision) {
                return Err(SetLimitsError::Conflict);
            }
        }
        let mut anchor = match input.reset_at {
            None => old.and_then(|row| row.reset_anchor),
            Some(value) => value,
        };
        let offset = input.utc_offset_minutes.or(old.map(|row| row.utc_offset_minutes)).unwrap_or(0);
        let interval_changed = old.is_some_and(|row| row.interval != input.interval);
        if input.interval == LimitInterval::Total {
            anchor = None;
        } else if interval_changed && input.reset_at.is_none() {
            anchor = limit_window(WindowSpec::of(input.interval), now).end;
        }
        let schedule_changed = old.is_some_and(|row| interval_changed || anchor != row.reset_anchor || offset != row.utc_offset_minutes);
        if (old.is_none() || schedule_changed) && input.interval != LimitInterval::Total && anchor.is_some_and(|at| at <= now) {
            return Err(SetLimitsError::InvalidSchedule);
        }
        if schedule_changed && input.interval != LimitInterval::Total && anchor.is_none() {
            return Err(SetLimitsError::InvalidSchedule);
        }
        let start = if schedule_changed {
            Some(old.expect("schedule_changed implies an old row").window(now).start)
        } else {
            old.and_then(|row| row.period_start).or(anchor.map(|_| now))
        };
        writes.push(Write { input, old, anchor, offset, start, id: old.map(|row| row.id.clone()).unwrap_or_else(|| new_id("")) });
    }

    for write in &writes {
        if write.old.is_some() {
            sqlx::query(
                "UPDATE cloud_team_limits SET \"interval\" = $1, ceiling = $2, reset_anchor = $3, utc_offset_minutes = $4,
                 period_start = $5, revision = revision + 1 WHERE id = $6",
            )
            .bind(write.input.interval.as_str())
            .bind(write.input.ceiling)
            .bind(write.anchor)
            .bind(write.offset)
            .bind(write.start)
            .bind(&write.id)
            .execute(&mut *tx)
            .await?;
        } else {
            sqlx::query(
                "INSERT INTO cloud_team_limits (id, team_id, member_user_id, scope, kind, \"interval\", ceiling, reset_anchor,
                 utc_offset_minutes, period_start) VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10)",
            )
            .bind(&write.id)
            .bind(team_id)
            .bind(member_user_id)
            .bind(&write.input.scope)
            .bind(write.input.kind.as_str())
            .bind(write.input.interval.as_str())
            .bind(write.input.ceiling)
            .bind(write.anchor)
            .bind(write.offset)
            .bind(write.start)
            .execute(&mut *tx)
            .await?;
        }
    }
    let kept: Vec<&String> = writes.iter().map(|write| &write.id).collect();
    for old in existing.iter().filter(|row| !kept.contains(&&row.id)) {
        sqlx::query("DELETE FROM cloud_team_limits WHERE id = $1").bind(&old.id).execute(&mut *tx).await?;
    }
    tx.commit().await?;
    Ok(())
}

/// Compare-and-swap makes a replayed reset a conflict, never a second reset.
pub async fn reset_limit(db: &PgPool, team_id: &str, member_user_id: &str, id: &str, revision: i32, now: i64) -> Result<bool, sqlx::Error> {
    let affected = sqlx::query(
        "UPDATE cloud_team_limits SET reset_at = $1, reset_generation = reset_generation + 1, revision = revision + 1
         WHERE id = $2 AND team_id = $3 AND member_user_id = $4 AND revision = $5",
    )
    .bind(now)
    .bind(id)
    .bind(team_id)
    .bind(member_user_id)
    .bind(revision)
    .execute(db)
    .await?
    .rows_affected();
    Ok(affected == 1)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::teams::limits::{requests_used, reserve, LimitKind};
    use crate::teams::windows::limit_window;
    use crate::test_support::{test_pool, seed_account, seed_cli_provider, seed_endpoint, seed_user, skip_without_db};
    use crate::time_utils::utc_ms;

    fn now_ms() -> i64 {
        utc_ms(2026, 8, 13, 12, 0, 0, 0)
    }

    fn input(scope: &str, kind: LimitKind, interval: LimitInterval, ceiling: f64) -> LimitInput {
        LimitInput { id: None, revision: None, reset_at: None, utc_offset_minutes: None, scope: scope.into(), kind, interval, ceiling }
    }

    async fn fixture() -> Option<(PgPool, TeamRow)> {
        let pool = test_pool().await?;
        let now = now_ms();
        seed_user(&pool, "owner").await;
        seed_user(&pool, "member").await;
        for (id, user, provider, label) in [
            ("acct_1", "owner", "claude-code", "One"),
            ("acct_2", "owner", "codex", "Two"),
            ("acct_cli", "owner", "my-slug", "Custom"),
            ("acct_theirs", "member", "claude-code", "Theirs"),
        ] {
            seed_account(&pool, id, user, provider, label, 0, "2026-01-01T00:00:00.000Z").await;
        }
        let team = create_team(&pool, "owner", "Team", now).await.expect("create").expect("team");
        sqlx::query("INSERT INTO cloud_team_members (team_id, user_id, role, joined_at) VALUES ($1, 'member', 'member', $2)")
            .bind(&team.id)
            .bind(now)
            .execute(&pool)
            .await
            .expect("add member");
        Some((pool, team))
    }

    async fn count(pool: &PgPool, table: &str) -> i64 {
        sqlx::query_scalar(&format!("SELECT COUNT(*) FROM {table}")).fetch_one(pool).await.expect("count")
    }

    async fn shared(pool: &PgPool, team: &TeamRow) -> Vec<String> {
        let mut shared: Vec<String> = list_shares(pool, &team.id).await.expect("shares").into_iter().map(|s| s.account_id).collect();
        shared.sort();
        shared
    }

    #[tokio::test]
    async fn accepts_only_the_sharers_own_builtin_accounts_endpoints_and_cli_providers() {
        let Some((pool, team)) = fixture().await else { return skip_without_db() };
        let now = now_ms();
        seed_endpoint(&pool, "acct_gw", "owner", "gw", "Gateway").await;
        seed_cli_provider(&pool, "acct_local", "owner", "local").await;
        assert_eq!(set_shares(&pool, &team.id, "owner", &["acct_1".into(), "acct_2".into(), "acct_gw".into()], now).await.expect("share"), None);
        assert_eq!(shared(&pool, &team).await, ["acct_1", "acct_2", "acct_gw"]);
        let endpoint = list_shares(&pool, &team.id).await.expect("shares").into_iter().find(|s| s.account_id == "acct_gw").expect("endpoint");
        assert_eq!(endpoint.endpoint, Some(SharedEndpoint { name: "Gateway".into(), cli: false }));
        assert_eq!((endpoint.provider.as_str(), endpoint.prefix_taken, endpoint.sharer_user_id.as_str()), ("gw", false, "owner"));
        assert_eq!(set_shares(&pool, &team.id, "owner", &["acct_theirs".to_string()], now).await.expect("share"), Some(ShareRejection::NotOwned));
        assert_eq!(set_shares(&pool, &team.id, "owner", &["acct_missing".to_string()], now).await.expect("share"), Some(ShareRejection::NotOwned));
        // A slug no provider owns is neither an endpoint nor a CLI provider.
        assert_eq!(set_shares(&pool, &team.id, "owner", &["acct_cli".to_string()], now).await.expect("share"), Some(ShareRejection::NotShareable));
        // A rejected edit leaves the previous list untouched.
        assert_eq!(shared(&pool, &team).await, ["acct_1", "acct_2", "acct_gw"]);
        // A CLI provider shares like an endpoint, by its slug.
        let all = ["acct_1".to_string(), "acct_2".to_string(), "acct_gw".to_string(), "acct_local".to_string()];
        assert_eq!(set_shares(&pool, &team.id, "owner", &all, now).await.expect("share"), None);
        let local = list_shares(&pool, &team.id).await.expect("shares").into_iter().find(|s| s.account_id == "acct_local").expect("cli");
        assert_eq!(local.endpoint, Some(SharedEndpoint { name: "local".into(), cli: true }));
        assert_eq!((local.provider.as_str(), local.prefix_taken), ("local", false));
        // A stranger cannot share at all.
        seed_user(&pool, "stranger").await;
        assert_eq!(set_shares(&pool, &team.id, "stranger", &[], now).await.expect("share"), Some(ShareRejection::NotMember));
    }

    /// Endpoints and CLI providers resolve from the same `<slug>/` position, so a team holds a
    /// slug once whichever kind holds it.
    #[tokio::test]
    async fn a_cli_share_and_an_endpoint_share_hold_one_slug_between_them() {
        let Some((pool, team)) = fixture().await else { return skip_without_db() };
        let now = now_ms();
        seed_cli_provider(&pool, "acct_owner_box", "owner", "box").await;
        seed_endpoint(&pool, "acct_member_box", "member", "box", "Member box").await;
        assert_eq!(set_shares(&pool, &team.id, "owner", &["acct_owner_box".to_string()], now).await.expect("share"), None);
        let refused = set_shares(&pool, &team.id, "member", &["acct_member_box".to_string()], now).await.expect("share");
        let Some(ShareRejection::Conflicts(conflicts)) = refused else { panic!("expected a conflict, got {refused:?}") };
        assert_eq!((conflicts[0].slug.as_str(), conflicts[0].shared_by_user_id.as_str()), ("box", "owner"));

        // The other way round: a member's endpoint renamed onto the CLI slug ties both.
        sqlx::query("DELETE FROM custom_providers WHERE id = 'cp_acct_member_box'").execute(&pool).await.expect("delete");
        sqlx::query("DELETE FROM upstream_accounts WHERE id = 'acct_member_box'").execute(&pool).await.expect("delete");
        seed_endpoint(&pool, "acct_member_gw", "member", "gw", "Member gateway").await;
        assert_eq!(set_shares(&pool, &team.id, "member", &["acct_member_gw".to_string()], now).await.expect("share"), None);
        sqlx::query("UPDATE custom_providers SET slug = 'box' WHERE id = 'cp_acct_member_gw'").execute(&pool).await.expect("rename");
        sqlx::query("UPDATE upstream_accounts SET provider = 'box' WHERE id = 'acct_member_gw'").execute(&pool).await.expect("rename");
        let shares = list_shares(&pool, &team.id).await.expect("shares");
        let taken: Vec<(&str, bool)> = shares.iter().filter(|s| s.provider == "box").map(|s| (s.account_id.as_str(), s.prefix_taken)).collect();
        assert_eq!(taken.len(), 2);
        assert!(taken.iter().all(|(_, taken)| *taken), "neither share wins the tie: {taken:?}");
    }

    #[tokio::test]
    async fn a_members_write_replaces_only_their_own_shares() {
        let Some((pool, team)) = fixture().await else { return skip_without_db() };
        let now = now_ms();
        assert_eq!(set_shares(&pool, &team.id, "member", &["acct_theirs".to_string()], now).await.expect("share"), None);
        assert_eq!(set_shares(&pool, &team.id, "owner", &["acct_1".to_string()], now).await.expect("share"), None);
        assert_eq!(shared(&pool, &team).await, ["acct_1", "acct_theirs"]);
        assert_eq!(set_shares(&pool, &team.id, "owner", &[], now).await.expect("share"), None);
        assert_eq!(shared(&pool, &team).await, ["acct_theirs"]);
        let share = list_shares(&pool, &team.id).await.expect("shares").remove(0);
        assert_eq!((share.sharer_user_id.as_str(), share.sharer_label()), ("member", "member@example.test".to_string()));
        assert_eq!(set_shares(&pool, &team.id, "member", &[], now).await.expect("share"), None);
        assert!(shared(&pool, &team).await.is_empty());
    }

    #[tokio::test]
    async fn refuses_a_second_share_of_a_slug_whole_and_lets_neither_side_of_a_later_tie_resolve() {
        let Some((pool, team)) = fixture().await else { return skip_without_db() };
        let now = now_ms();
        seed_endpoint(&pool, "acct_gw", "owner", "gw", "Owner gateway").await;
        seed_endpoint(&pool, "acct_member_gw", "member", "gw", "Member gateway").await;
        seed_endpoint(&pool, "acct_other", "member", "other", "Other").await;
        assert_eq!(set_shares(&pool, &team.id, "owner", &["acct_gw".to_string()], now).await.expect("share"), None);
        let refused = set_shares(&pool, &team.id, "member", &["acct_theirs".to_string(), "acct_member_gw".to_string()], now).await.expect("share");
        assert_eq!(
            refused,
            Some(ShareRejection::Conflicts(vec![ShareConflict {
                account_id: "acct_member_gw".into(),
                slug: "gw".into(),
                shared_by_user_id: "owner".into(),
                shared_by_label: "owner@example.test".into(),
            }]))
        );
        // Nothing was saved, not even the account that had no conflict.
        assert_eq!(shared(&pool, &team).await, ["acct_gw"]);

        // A later rename onto a held slug ties the two shares: neither keeps the prefix.
        assert_eq!(set_shares(&pool, &team.id, "member", &["acct_other".to_string()], now + 1).await.expect("share"), None);
        sqlx::query("UPDATE custom_providers SET slug = 'gw2' WHERE id = 'cp_acct_member_gw'").execute(&pool).await.expect("free slug");
        let rename = |slug: &'static str| {
            let pool = pool.clone();
            async move {
                sqlx::query("UPDATE upstream_accounts SET provider = $1 WHERE id = 'acct_other'").bind(slug).execute(&pool).await.expect("rename account");
                sqlx::query("UPDATE custom_providers SET slug = $1 WHERE id = 'cp_acct_other'").bind(slug).execute(&pool).await.expect("rename slug");
            }
        };
        let taken = || async {
            list_shares(&pool, &team.id).await.expect("shares").into_iter().map(|s| (s.account_id, s.prefix_taken)).collect::<Vec<_>>()
        };
        rename("gw").await;
        assert_eq!(taken().await, [("acct_other".to_string(), true), ("acct_gw".to_string(), true)]);
        // Renaming either share away restores the other.
        rename("other").await;
        assert_eq!(taken().await, [("acct_other".to_string(), false), ("acct_gw".to_string(), false)]);
        rename("gw").await;
        // The member keeps managing their list: a share they already hold is not re-checked.
        assert_eq!(set_shares(&pool, &team.id, "member", &["acct_other".to_string(), "acct_theirs".to_string()], now + 2).await.expect("share"), None);
        assert!(taken().await.iter().filter(|(id, _)| id != "acct_theirs").all(|(_, tied)| *tied));
        // Withdrawing either share restores the other.
        assert_eq!(set_shares(&pool, &team.id, "member", &["acct_theirs".to_string()], now + 3).await.expect("share"), None);
        assert_eq!(taken().await, [("acct_theirs".to_string(), false), ("acct_gw".to_string(), false)]);
    }

    #[tokio::test]
    async fn admits_one_of_two_concurrent_shares_of_one_slug() {
        let Some((pool, team)) = fixture().await else { return skip_without_db() };
        seed_endpoint(&pool, "acct_gw", "owner", "gw", "Owner gateway").await;
        seed_endpoint(&pool, "acct_member_gw", "member", "gw", "Member gateway").await;
        let mut set = tokio::task::JoinSet::new();
        for (user, account) in [("owner", "acct_gw"), ("member", "acct_member_gw")] {
            let pool = pool.clone();
            let team_id = team.id.clone();
            set.spawn(async move { set_shares(&pool, &team_id, user, &[account.to_string()], now_ms()).await.expect("share") });
        }
        let mut outcomes = Vec::new();
        while let Some(result) = set.join_next().await {
            outcomes.push(result.expect("task"));
        }
        assert_eq!(outcomes.iter().filter(|outcome| outcome.is_none()).count(), 1);
        assert!(outcomes.iter().any(|outcome| matches!(outcome, Some(ShareRejection::Conflicts(_)))));
        assert_eq!(count(&pool, "cloud_team_shares").await, 1);
    }

    #[tokio::test]
    async fn withdrawing_or_leaving_drops_the_share_its_order_limits_caps_and_ledger() {
        let Some((pool, team)) = fixture().await else { return skip_without_db() };
        let now = now_ms();
        seed_user(&pool, "third").await;
        sqlx::query("INSERT INTO cloud_team_members (team_id, user_id, role, joined_at) VALUES ($1, 'third', 'member', $2)")
            .bind(&team.id)
            .bind(now)
            .execute(&pool)
            .await
            .expect("add member");
        seed_account(&pool, "acct_more", "member", "codex", "More", 0, "2026-01-01T00:00:00.000Z").await;
        set_shares(&pool, &team.id, "member", &["acct_theirs".to_string(), "acct_more".to_string()], now).await.expect("share");
        set_shares(&pool, &team.id, "owner", &["acct_1".to_string()], now).await.expect("share");
        for account in ["acct_theirs", "acct_more"] {
            sqlx::query("INSERT INTO cloud_team_pool_order (user_id, account_id, priority) VALUES ('third', $1, 0)").bind(account).execute(&pool).await.expect("order");
        }
        // The member orders the owner's share too; that row goes when they leave.
        sqlx::query("INSERT INTO cloud_team_pool_order (user_id, account_id, priority) VALUES ('member', 'acct_1', 0)").execute(&pool).await.expect("order");
        for account in ["acct_theirs", "acct_more"] {
            let limit = input(&format!("account:{account}"), LimitKind::Requests, LimitInterval::Daily, 5.0);
            let model = input(&format!("model:{account}/m"), LimitKind::Usd, LimitInterval::Daily, 5.0);
            let current = list_limits(&pool, &team.id, Some("third")).await.expect("limits");
            let expected: Vec<LimitVersion> = current.iter().map(|row| LimitVersion { id: row.id.clone(), revision: row.revision }).collect();
            let mut rows: Vec<LimitInput> = current
                .iter()
                .map(|row| LimitInput { id: Some(row.id.clone()), revision: Some(row.revision), ..input(&row.scope, row.kind, row.interval, row.ceiling) })
                .collect();
            rows.extend([limit, model]);
            set_limits(&pool, &team.id, "member", "third", &rows, now, &expected).await.expect("limits");
            let cap = input(&share_scope(account), LimitKind::Requests, LimitInterval::Daily, 5.0);
            set_caps(&pool, &team.id, "member", account, &[cap], now, &[]).await.expect("cap");
        }
        let cap = list_caps(&pool, &team.id).await.expect("caps").into_iter().find(|c| c.scope == "share:acct_theirs").expect("cap");
        reserve(&pool, std::slice::from_ref(&cap.id), "member", now).await.expect("reserve").expect("admitted");
        // Caps live beside, never inside, the member's limit list.
        assert!(list_limits(&pool, &team.id, Some("member")).await.expect("limits").is_empty());
        assert_eq!(list_limits(&pool, &team.id, Some("third")).await.expect("limits").len(), 4);

        assert!(withdraw_share(&pool, &team.id, "acct_theirs").await.expect("withdraw"));
        assert!(!withdraw_share(&pool, &team.id, "acct_theirs").await.expect("withdraw"));
        let scopes: Vec<String> = sqlx::query_scalar("SELECT scope FROM cloud_team_limits ORDER BY scope").fetch_all(&pool).await.expect("scopes");
        assert_eq!(scopes, ["account:acct_more", "model:acct_more/m", "share:acct_more"]);
        assert_eq!(count(&pool, "cloud_team_requests").await, 0);
        assert_eq!(count(&pool, "cloud_team_pool_order WHERE account_id = 'acct_theirs'").await, 0);
        // A cap write on a share that is gone is refused, not stored.
        let late = input(&share_scope("acct_theirs"), LimitKind::Usd, LimitInterval::Daily, 1.0);
        assert!(matches!(set_caps(&pool, &team.id, "member", "acct_theirs", &[late], now, &[]).await, Err(SetLimitsError::NotShared)));

        remove_member(&pool, &team.id, "member").await.expect("leave");
        assert_eq!(shared(&pool, &team).await, ["acct_1"]);
        assert_eq!(count(&pool, "cloud_team_limits").await, 0);
        assert_eq!(count(&pool, "cloud_team_pool_order").await, 0);
    }

    #[tokio::test]
    async fn the_owner_cannot_write_a_cap_and_a_cap_write_never_touches_member_limits() {
        let Some((pool, team)) = fixture().await else { return skip_without_db() };
        let now = now_ms();
        set_shares(&pool, &team.id, "member", &["acct_theirs".to_string()], now).await.expect("share");
        replace_limits(&pool, &team.id, "owner", "member", &[input("pool:owner", LimitKind::Requests, LimitInterval::Daily, 3.0)], now).await.expect("limits");
        let cap = input(&share_scope("acct_theirs"), LimitKind::Usd, LimitInterval::Weekly, 2.0);
        // The share is the member's: the team owner's id is not its sharer.
        assert!(matches!(set_caps(&pool, &team.id, "owner", "acct_theirs", std::slice::from_ref(&cap), now, &[]).await, Err(SetLimitsError::NotShared)));
        set_caps(&pool, &team.id, "member", "acct_theirs", &[cap], now, &[]).await.expect("cap");
        // Each set has its own revision guard: the member list is unchanged and still writable.
        let limits = list_limits(&pool, &team.id, Some("member")).await.expect("limits");
        assert_eq!(limits.iter().map(|row| row.scope.as_str()).collect::<Vec<_>>(), ["pool:owner"]);
        let expected = vec![LimitVersion { id: limits[0].id.clone(), revision: limits[0].revision }];
        set_limits(&pool, &team.id, "owner", "member", &[], now, &expected).await.expect("clear limits");
        assert_eq!(list_caps(&pool, &team.id).await.expect("caps").len(), 1);
    }

    #[tokio::test]
    async fn drops_the_share_and_its_pool_order_when_the_account_is_deleted() {
        let Some((pool, team)) = fixture().await else { return skip_without_db() };
        set_shares(&pool, &team.id, "owner", &["acct_1".to_string()], now_ms()).await.expect("share");
        sqlx::query("INSERT INTO cloud_team_pool_order (user_id, account_id, priority) VALUES ('member', 'acct_1', 0)")
            .execute(&pool)
            .await
            .expect("order");
        sqlx::query("DELETE FROM upstream_accounts WHERE id = 'acct_1'").execute(&pool).await.expect("delete");
        assert_eq!(list_shares(&pool, &team.id).await.expect("shares"), Vec::new());
        assert_eq!(count(&pool, "cloud_team_shares").await, 0);
        assert_eq!(count(&pool, "cloud_team_pool_order").await, 0);
    }

    #[tokio::test]
    async fn hides_an_account_that_changed_owner_without_deleting_the_row() {
        let Some((pool, team)) = fixture().await else { return skip_without_db() };
        seed_user(&pool, "stranger").await;
        set_shares(&pool, &team.id, "owner", &["acct_1".to_string()], now_ms()).await.expect("share");
        // The sharer is whoever owns the account now, and a non-member lends nothing.
        sqlx::query("UPDATE upstream_accounts SET user_id = 'stranger' WHERE id = 'acct_1'").execute(&pool).await.expect("move");
        assert_eq!(list_shares(&pool, &team.id).await.expect("shares"), Vec::new());
        assert_eq!(count(&pool, "cloud_team_shares").await, 1);
    }

    #[tokio::test]
    async fn admits_exactly_one_concurrent_team_create() {
        let Some((pool, _team)) = fixture().await else { return skip_without_db() };
        seed_user(&pool, "solo").await;
        let mut set = tokio::task::JoinSet::new();
        for index in 0..8 {
            let pool = pool.clone();
            set.spawn(async move { create_team(&pool, "solo", &format!("Team {index}"), now_ms()).await });
        }
        let mut created = 0;
        while let Some(result) = set.join_next().await {
            if result.expect("task").expect("create").is_some() {
                created += 1;
            }
        }
        assert_eq!(created, 1);
        assert_eq!(count(&pool, "cloud_teams WHERE owner_user_id = 'solo'").await, 1);
        assert_eq!(count(&pool, "cloud_team_members WHERE user_id = 'solo'").await, 1);
        // Somebody who already joined a team cannot own one.
        assert_eq!(create_team(&pool, "member", "Second", now_ms()).await.expect("create"), None);
    }

    #[tokio::test]
    async fn keeps_accrued_requests_across_amount_schedule_and_total_edits() {
        let Some((pool, team)) = fixture().await else { return skip_without_db() };
        let now = now_ms();
        replace_limits(&pool, &team.id, "owner", "member", &[input("pool:owner", LimitKind::Requests, LimitInterval::Daily, 4.0)], now)
            .await
            .expect("set limits");
        let row = list_limits(&pool, &team.id, Some("member")).await.expect("limits").remove(0);
        reserve(&pool, std::slice::from_ref(&row.id), "member", now).await.expect("reserve").expect("admitted");

        let next = now + 86_400_000;
        let weekly = LimitInput {
            reset_at: Some(Some(next)),
            utc_offset_minutes: Some(480),
            interval: LimitInterval::Weekly,
            ceiling: 8.0,
            ..input("pool:owner", LimitKind::Requests, LimitInterval::Weekly, 8.0)
        };
        let expected = vec![LimitVersion { id: row.id.clone(), revision: row.revision }];
        set_limits(&pool, &team.id, "owner", "member", &[weekly], now + 1, &expected).await.expect("reschedule");
        let row = list_limits(&pool, &team.id, Some("member")).await.expect("limits").remove(0);
        assert_eq!(requests_used(&pool, std::slice::from_ref(&row.id), now + 2).await.expect("used").get(&row.id), Some(&1));
        assert_eq!(limit_window(row.spec(), now + 2).end, Some(next));
        // After the reset the same ledger no longer counts against the new window.
        assert_eq!(requests_used(&pool, std::slice::from_ref(&row.id), next).await.expect("used").get(&row.id), None);

        let total = LimitInput { revision: Some(row.revision), id: Some(row.id.clone()), ..input("pool:owner", LimitKind::Requests, LimitInterval::Total, 8.0) };
        let expected = vec![LimitVersion { id: row.id.clone(), revision: row.revision }];
        set_limits(&pool, &team.id, "owner", "member", &[total], now + 3, &expected).await.expect("to total");
        let row = list_limits(&pool, &team.id, Some("member")).await.expect("limits").remove(0);
        assert_eq!(limit_window(row.spec(), now + 4).end, None);
        assert_eq!(requests_used(&pool, std::slice::from_ref(&row.id), next + 1).await.expect("used").get(&row.id), Some(&1));
    }

    #[tokio::test]
    async fn isolates_a_reset_from_in_flight_settlements_and_other_limits() {
        let Some((pool, team)) = fixture().await else { return skip_without_db() };
        let now = now_ms();
        replace_limits(
            &pool,
            &team.id,
            "owner",
            "member",
            &[
                input("pool:owner", LimitKind::Requests, LimitInterval::Weekly, 1.0),
                input("pool:owner/codex", LimitKind::Requests, LimitInterval::Weekly, 3.0),
            ],
            now,
        )
        .await
        .expect("set limits");
        let rows = list_limits(&pool, &team.id, Some("member")).await.expect("limits");
        let row = rows.iter().find(|r| r.scope == "pool:owner").expect("team row").clone();
        let other = rows.iter().find(|r| r.scope != "pool:owner").expect("other row").clone();
        let old = reserve(&pool, &[row.id.clone(), other.id.clone()], "member", now).await.expect("reserve").expect("admitted");

        assert!(reset_limit(&pool, &team.id, "member", &row.id, 0, now).await.expect("reset"));
        // The same revision cannot reset twice, even in the same millisecond.
        assert!(!reset_limit(&pool, &team.id, "member", &row.id, 0, now + 1).await.expect("reset"));
        // Before the reset instant the window has not opened yet.
        assert!(reserve(&pool, std::slice::from_ref(&row.id), "member", now - 1).await.expect("reserve").is_none());
        let fresh = reserve(&pool, std::slice::from_ref(&row.id), "member", now).await.expect("reserve").expect("admitted");
        assert_eq!(fresh.len(), 1);

        crate::teams::limits::settle(&pool, &old, "consumed", now + 10).await.expect("settle");
        crate::teams::limits::settle(&pool, &old, "consumed", now + 11).await.expect("idempotent");
        let used = requests_used(&pool, &[row.id.clone(), other.id.clone()], now + 12).await.expect("used");
        assert_eq!(used.get(&row.id), Some(&1));
        assert_eq!(used.get(&other.id), Some(&1));
        assert!(reserve(&pool, std::slice::from_ref(&row.id), "member", now + 12).await.expect("reserve").is_none());
        let current = list_limits(&pool, &team.id, Some("member")).await.expect("limits").into_iter().find(|r| r.id == row.id).expect("row");
        assert_eq!(limit_window(current.spec(), now + 12).end, limit_window(row.spec(), now).end);
        assert_eq!(count(&pool, "cloud_team_requests").await, 3);
    }

    #[tokio::test]
    async fn allows_exactly_one_concurrent_full_list_edit_and_rejects_a_stale_deletion() {
        let Some((pool, team)) = fixture().await else { return skip_without_db() };
        let now = now_ms();
        replace_limits(&pool, &team.id, "owner", "member", &[input("pool:owner", LimitKind::Requests, LimitInterval::Daily, 4.0)], now)
            .await
            .expect("set limits");
        let row = list_limits(&pool, &team.id, Some("member")).await.expect("limits").remove(0);
        let expected = vec![LimitVersion { id: row.id.clone(), revision: 0 }];
        let mut set = tokio::task::JoinSet::new();
        for ceiling in [8.0, 16.0] {
            let pool = pool.clone();
            let team_id = team.id.clone();
            let expected = expected.clone();
            set.spawn(async move {
                set_limits(&pool, &team_id, "owner", "member", &[input("pool:owner", LimitKind::Requests, LimitInterval::Daily, ceiling)], now, &expected).await
            });
        }
        let mut ok = 0;
        let mut conflicts = 0;
        while let Some(result) = set.join_next().await {
            match result.expect("task") {
                Ok(()) => ok += 1,
                Err(SetLimitsError::Conflict) => conflicts += 1,
                Err(error) => panic!("unexpected error: {error}"),
            }
        }
        assert_eq!((ok, conflicts), (1, 1));
        // A deletion carrying the stale version is refused too.
        let error = set_limits(&pool, &team.id, "owner", "member", &[], now, &expected).await.expect_err("stale");
        assert!(matches!(error, SetLimitsError::Conflict));
        assert_eq!(list_limits(&pool, &team.id, Some("member")).await.expect("limits").len(), 1);
    }

    #[tokio::test]
    async fn rejects_a_schedule_in_the_past_and_a_cleared_one() {
        let Some((pool, team)) = fixture().await else { return skip_without_db() };
        let now = now_ms();
        let past = LimitInput { reset_at: Some(Some(now - 1)), ..input("pool:owner", LimitKind::Requests, LimitInterval::Daily, 4.0) };
        assert!(matches!(replace_limits(&pool, &team.id, "owner", "member", &[past], now).await, Err(SetLimitsError::InvalidSchedule)));
        replace_limits(&pool, &team.id, "owner", "member", &[input("pool:owner", LimitKind::Requests, LimitInterval::Daily, 4.0)], now)
            .await
            .expect("set limits");
        let row = list_limits(&pool, &team.id, Some("member")).await.expect("limits").remove(0);
        let expected = vec![LimitVersion { id: row.id.clone(), revision: row.revision }];
        // Moving a scheduled row back to "no schedule" is not a schedule at all.
        let cleared = LimitInput {
            id: Some(row.id.clone()),
            revision: Some(row.revision),
            reset_at: Some(Some(now + 86_400_000)),
            ..input("pool:owner", LimitKind::Requests, LimitInterval::Daily, 4.0)
        };
        set_limits(&pool, &team.id, "owner", "member", &[cleared], now, &expected).await.expect("schedule");
        let row = list_limits(&pool, &team.id, Some("member")).await.expect("limits").remove(0);
        let expected = vec![LimitVersion { id: row.id.clone(), revision: row.revision }];
        let drop_schedule = LimitInput {
            id: Some(row.id.clone()),
            revision: Some(row.revision),
            reset_at: Some(None),
            ..input("pool:owner", LimitKind::Requests, LimitInterval::Daily, 4.0)
        };
        assert!(matches!(
            set_limits(&pool, &team.id, "owner", "member", &[drop_schedule], now, &expected).await,
            Err(SetLimitsError::InvalidSchedule)
        ));
    }

    /// Two sharers limiting one member: each full-list write reads, compares and replaces only
    /// the writer's own pool, a row outside it is refused, and leaving takes the leaver's pool rows.
    #[tokio::test]
    async fn each_sharer_writes_only_their_own_pool() {
        let Some((pool, team)) = fixture().await else { return skip_without_db() };
        let now = now_ms();
        seed_user(&pool, "third").await;
        sqlx::query("INSERT INTO cloud_team_members (team_id, user_id, role, joined_at) VALUES ($1, 'third', 'member', $2)")
            .bind(&team.id)
            .bind(now)
            .execute(&pool)
            .await
            .expect("add member");
        set_shares(&pool, &team.id, "owner", &["acct_1".to_string()], now).await.expect("share");
        set_shares(&pool, &team.id, "member", &["acct_theirs".to_string()], now).await.expect("share");
        replace_limits(&pool, &team.id, "owner", "third", &[input("pool:owner", LimitKind::Requests, LimitInterval::Daily, 3.0)], now)
            .await
            .expect("owner pool");
        // The member's write sees an empty pool of their own: no expected rows, and the owner's
        // row is neither a conflict nor deleted.
        set_limits(&pool, &team.id, "member", "third", &[input("account:acct_theirs", LimitKind::Unlimited, LimitInterval::Total, 0.0)], now, &[])
            .await
            .expect("member pool");
        let mut scopes: Vec<String> = list_limits(&pool, &team.id, Some("third")).await.expect("limits").into_iter().map(|row| row.scope).collect();
        scopes.sort();
        assert_eq!(scopes, ["account:acct_theirs", "pool:owner"]);
        assert_eq!(pool_limits(&pool, &team.id, "member", "third").await.expect("pool").len(), 1);
        // Clearing the owner's pool leaves the member's row.
        replace_limits(&pool, &team.id, "owner", "third", &[], now).await.expect("clear owner pool");
        let scopes: Vec<String> = list_limits(&pool, &team.id, Some("third")).await.expect("limits").into_iter().map(|row| row.scope).collect();
        assert_eq!(scopes, ["account:acct_theirs"]);

        // Another pool's scope, another sharer's account, and a self row are all refused.
        for (editor, member, scope) in [
            ("owner", "third", "pool:member"),
            ("owner", "third", "account:acct_theirs"),
            ("owner", "third", "model:acct_theirs/m"),
            ("member", "third", "pool:owner/codex"),
            ("owner", "owner", "pool:owner"),
            // An account the owner owns but has not shared is in nobody's pool.
            ("owner", "third", "account:acct_2"),
        ] {
            let result = set_limits(&pool, &team.id, editor, member, &[input(scope, LimitKind::Requests, LimitInterval::Daily, 1.0)], now, &[]).await;
            assert!(matches!(result, Err(SetLimitsError::ForeignScope)), "{editor} -> {member} {scope}: {result:?}");
        }

        replace_limits(&pool, &team.id, "member", "third", &[
            input("account:acct_theirs", LimitKind::Unlimited, LimitInterval::Total, 0.0),
            input("pool:member", LimitKind::Requests, LimitInterval::Daily, 9.0),
        ], now)
        .await
        .expect("member pool");
        replace_limits(&pool, &team.id, "owner", "third", &[input("pool:owner/claude-code", LimitKind::Requests, LimitInterval::Daily, 2.0)], now)
            .await
            .expect("owner pool");
        remove_member(&pool, &team.id, "member").await.expect("leave");
        let scopes: Vec<String> = list_limits(&pool, &team.id, Some("third")).await.expect("limits").into_iter().map(|row| row.scope).collect();
        assert_eq!(scopes, ["pool:owner/claude-code"]);
    }

    #[tokio::test]
    async fn a_share_starts_restricted_and_only_its_row_changes_access() {
        let Some((pool, team)) = fixture().await else { return skip_without_db() };
        let now = now_ms();
        set_shares(&pool, &team.id, "owner", &["acct_1".to_string(), "acct_2".to_string()], now).await.expect("share");
        assert!(list_shares(&pool, &team.id).await.expect("shares").iter().all(|share| !share.public));
        assert!(set_access(&pool, &team.id, "acct_1", true).await.expect("access"));
        assert!(!set_access(&pool, &team.id, "acct_missing", true).await.expect("access"));
        let public: Vec<(String, bool)> = list_shares(&pool, &team.id).await.expect("shares").into_iter().map(|s| (s.account_id, s.public)).collect();
        assert!(public.contains(&("acct_1".to_string(), true)) && public.contains(&("acct_2".to_string(), false)));
        // Re-saving the share list keeps a kept share's access.
        set_shares(&pool, &team.id, "owner", &["acct_1".to_string()], now + 1).await.expect("share");
        assert!(list_shares(&pool, &team.id).await.expect("shares")[0].public);
    }
}
