//! The core's pool extension, implemented for teams (docs/teams.md § Core dependency: pool
//! extension; contract in docs/extensions.md § Pool extension).
//!
//! The core owns candidate ordering and dispatch; this module only answers what the teams
//! layer knows: which of another member's rows and endpoints a viewer may borrow, whether one
//! attempt on a shared account is inside the caller's team limits and the share's caps, where
//! the viewer wants a borrowed row in their own pool, the limit and cap bars on a viewer's own
//! shared rows, and the sharer labels the Logs page shows.
//!
//! Nothing is cached: authorization is read fresh from the database on every attempt. A
//! candidate list is built once per request and walked afterwards, so a cached membership or
//! share set could admit a member who was removed, or an account whose share was withdrawn,
//! in between. Correctness is worth the queries per attempt.

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};

use async_trait::async_trait;
use kano_proxy_core::db::accounts::read_usage_snapshot;
use kano_proxy_core::db::{AccountRow, CliProviderRow, CustomProviderRow};
use kano_proxy_core::pool::extension::{
    AttemptLease, LeaseOutcome, ListSharedOptions, PoolExtension, ReserveContext, ReserveOutcome, SharedAccount, SharedCliProvider,
    SharedCustomProvider, SharedLabel, ShareInfo,
};
use kano_proxy_core::providers::{AccountUsage, ProviderId, UsageWindow};
use kano_proxy_core::routing::types::RoutingCandidate;
use kano_proxy_core::AppState;
use sqlx::{FromRow, PgPool, Row};

use super::limits::{
    covering_limits, covers, limits_used, matching_limits, reserve_charges, settle, share_scope, AttemptTarget, LimitKind, LimitRow, TeamFacts,
    SHARE_SCOPE_PREFIX,
};
use super::store::{list_limits, list_shares, user_label, ShareRow, SHARER_IS_MEMBER, SHARE_IS_ON};
use kano_proxy_core::db::accounts::iso_from_ms;

/// Everything about one member that does not depend on the candidate at hand.
struct MemberState {
    team_id: String,
    team_name: String,
    /// Every live share of the team (each still owned by a current member), with its tie state.
    shares: Vec<ShareRow>,
    /// The current members and the shares, as the limit maths reads them.
    facts: TeamFacts,
    /// That member's own limit rows in every pool, of every scope and kind, caps excluded.
    limits: Vec<LimitRow>,
}

#[derive(Default)]
pub struct TeamPoolExtension;

impl TeamPoolExtension {
    pub fn new() -> Self {
        Self
    }
}

/// One admitted attempt's reservations, settled exactly once.
struct TeamLease {
    db: PgPool,
    reservations: Vec<String>,
    settled: AtomicBool,
}

#[async_trait]
impl AttemptLease for TeamLease {
    async fn settle(&self, outcome: LeaseOutcome) -> anyhow::Result<()> {
        // The UPDATE only touches `reserved` rows, so a second call is a no-op even across
        // processes; the flag saves the round trip.
        if self.settled.swap(true, Ordering::SeqCst) {
            return Ok(());
        }
        let state = match outcome {
            LeaseOutcome::Consumed => "consumed",
            LeaseOutcome::Released => "released",
        };
        settle(&self.db, &self.reservations, state, kano_proxy_core::app::now_ms()).await?;
        Ok(())
    }
}

/// The caller's current team, the accounts it currently shares (each still owned by a current
/// member), and the caller's own limit rows — all as committed right now, never from a cache.
async fn load_member_state(db: &PgPool, user_id: &str) -> anyhow::Result<Option<MemberState>> {
    let team = sqlx::query(
        "SELECT t.id, t.name, ARRAY(SELECT o.user_id FROM cloud_team_members o WHERE o.team_id = t.id) AS member_user_ids
         FROM cloud_team_members m JOIN cloud_teams t ON t.id = m.team_id WHERE m.user_id = $1",
    )
    .bind(user_id)
    .fetch_optional(db)
    .await?;
    let Some(team) = team else { return Ok(None) };
    let team_id: String = team.get("id");
    let (shares, limits) = tokio::try_join!(list_shares(db, &team_id), list_limits(db, &team_id, Some(user_id)))?;
    let facts = TeamFacts {
        member_user_ids: team.get("member_user_ids"),
        shares: shares.iter().map(ShareRow::share_ref).collect(),
    };
    Ok(Some(MemberState { team_id, team_name: team.get("name"), shares, facts, limits }))
}

/// The caps on these accounts, each one only while its author is still the account's owner.
async fn caps_on(db: &PgPool, team_id: &str, account_ids: &[&str]) -> anyhow::Result<Vec<LimitRow>> {
    if account_ids.is_empty() {
        return Ok(Vec::new());
    }
    let rows = sqlx::query(
        "SELECT l.* FROM cloud_team_limits l
         JOIN upstream_accounts a ON l.scope = $3 || a.id AND a.user_id = l.member_user_id
         WHERE l.team_id = $1 AND a.id = ANY($2) ORDER BY l.scope, l.kind",
    )
    .bind(team_id)
    .bind(account_ids)
    .bind(SHARE_SCOPE_PREFIX)
    .fetch_all(db)
    .await?;
    Ok(rows.iter().map(LimitRow::from_row).collect::<Result<_, _>>()?)
}

/// `12`, `1.2k`, `3M`; USD carries a `$` and up to two decimals below a thousand.
fn amount(n: f64, kind: LimitKind) -> String {
    let short = |v: f64| -> String {
        if v >= 1e6 {
            format!("{}M", trim(v / 1e6, 1))
        } else if v >= 1e3 {
            format!("{}k", trim(v / 1e3, 1))
        } else if kind == LimitKind::Usd {
            trim(v, 2)
        } else {
            format!("{}", v.round() as i64)
        }
    };
    if kind == LimitKind::Usd {
        format!("${}", short(n))
    } else {
        short(n)
    }
}

/// `toFixed(decimals).replace(/\.?0+$/, "")`.
fn trim(v: f64, decimals: usize) -> String {
    let text = format!("{v:.decimals$}");
    let trimmed = text.trim_end_matches('0');
    let trimmed = trimmed.strip_suffix('.').unwrap_or(trimmed);
    if trimmed.is_empty() {
        "0".to_string()
    } else {
        trimmed.to_string()
    }
}

fn bar(label: &str, limit: &LimitRow, spent: f64, now: i64) -> UsageWindow {
    UsageWindow {
        label: label.into(),
        value: Some(format!("{} / {}", amount(spent, limit.kind), amount(limit.ceiling, limit.kind))),
        utilization: Some(if limit.ceiling > 0.0 { (spent / limit.ceiling * 100.0).min(100.0) } else { 100.0 }),
        resets_at: limit.window(now).end.map(iso_from_ms),
        // A member allowance or a cap covers every model on the share.
        scope: None,
        // A count against a limit, not an upstream window: the pace mark stays off it.
        window_seconds: None,
    }
}

/// The bars on each account (docs/teams.md § Web): with `allowance`, every counting limit of
/// the viewer's that governs it — its sharer's pool, that pool's provider, the account itself,
/// or one of its models — as a window with what they have used of it; then one `Cap` bar per cap on the
/// share, with what the team has used of it in total. An `unlimited` row has nothing to count
/// and draws no bar.
async fn bars(db: &PgPool, state: &MemberState, accounts: &[&AccountRow], allowance: bool, now: i64) -> anyhow::Result<HashMap<String, Vec<UsageWindow>>> {
    let mut result: HashMap<String, Vec<UsageWindow>> = HashMap::new();
    let member_rows: Vec<&LimitRow> =
        if allowance { state.limits.iter().filter(|row| row.kind != LimitKind::Unlimited).collect() } else { Vec::new() };
    let ids: Vec<&str> = accounts.iter().map(|account| account.id.as_str()).collect();
    let caps = caps_on(db, &state.team_id, &ids).await?;
    if member_rows.is_empty() && caps.is_empty() {
        return Ok(result);
    }
    let counted: Vec<&LimitRow> = member_rows.iter().copied().chain(caps.iter()).collect();
    let used = limits_used(db, &counted, &state.facts, now).await?;
    let spent = |limit: &LimitRow| used.get(&limit.id).copied().unwrap_or(0.0);
    for account in accounts {
        let mut windows: Vec<UsageWindow> = member_rows
            .iter()
            .filter(|limit| covers(limit, &account.user_id, &account.provider, &account.id))
            .map(|limit| bar(if limit.kind == LimitKind::Usd { "Usage" } else { "Request" }, limit, spent(limit), now))
            .collect();
        let scope = share_scope(&account.id);
        windows.extend(caps.iter().filter(|cap| cap.scope == scope).map(|cap| bar("Cap", cap, spent(cap), now)));
        if !windows.is_empty() {
            result.insert(account.id.clone(), windows);
        }
    }
    Ok(result)
}

/// The upstream windows (5h, Week, …) of an account the viewer holds an unlimited grant on,
/// from the snapshot the core already stores on the row. Read-only: a borrower's page never asks upstream about the
/// owner's account, so these are as fresh as the owner's page or the router last made them.
/// The snapshot's error text and identity blob stay with the owner.
fn stored_usage_windows(account: &AccountRow) -> Vec<UsageWindow> {
    read_usage_snapshot(account)
        .map(|snapshot| snapshot.windows.into_iter().filter_map(|w| serde_json::from_value(w).ok()).collect())
        .unwrap_or_default()
}

/// Whether the viewer may borrow this account, and whether an `unlimited` row of theirs covers
/// it (so they see its stored upstream windows). A Restricted share needs a covering row in its
/// sharer's pool, the team owner's included; a Public one needs none (docs/teams.md § Limits
/// "Access").
fn grant(state: &MemberState, sharer_user_id: &str, provider: &str, account_id: &str, public: bool) -> Option<bool> {
    let covering = covering_limits(&state.limits, sharer_user_id, provider, account_id);
    if covering.is_empty() && !public {
        return None;
    }
    Some(covering.iter().any(|limit| limit.kind == LimitKind::Unlimited))
}

/// A borrowed row's usage for the Providers page: the viewer's allowance and `Cap` bars, then,
/// under an `unlimited` grant, the account's own stored windows and credits.
async fn borrowed_usage(
    db: &PgPool,
    state: &MemberState,
    accounts: &[(&AccountRow, bool)],
    now: i64,
) -> anyhow::Result<HashMap<String, AccountUsage>> {
    let rows: Vec<&AccountRow> = accounts.iter().map(|(account, _)| *account).collect();
    let bars = bars(db, state, &rows, true, now).await?;
    let mut usage = HashMap::new();
    for (account, usage_visible) in accounts {
        let mut windows = bars.get(&account.id).cloned().unwrap_or_default();
        // Whoever sees the account's own windows also sees its credits and whether it routes
        // on them (docs/teams.md § Scope); the core reads both off the row itself.
        if *usage_visible {
            windows.extend(stored_usage_windows(account));
        }
        if !windows.is_empty() || *usage_visible {
            usage.insert(account.id.clone(), AccountUsage { windows, show_credits: *usage_visible });
        }
    }
    Ok(usage)
}

/// Other members' slug-holding shares of one kind (endpoints, or CLI providers with `cli`) the
/// viewer may borrow, each with whether they see its stored windows: on, not the viewer's own,
/// not tied with another share on its slug, and Public or covered by one of the viewer's rows.
fn lendable<'a>(state: &'a MemberState, viewer_user_id: &str, cli: bool) -> Vec<(&'a ShareRow, bool)> {
    state
        .shares
        .iter()
        .filter(|share| share.endpoint.as_ref().is_some_and(|endpoint| endpoint.cli == cli))
        .filter(|share| !share.prefix_taken && share.off_since.is_none() && share.sharer_user_id != viewer_user_id)
        .filter_map(|share| grant(state, &share.sharer_user_id, &share.provider, &share.account_id, share.public).map(|visible| (share, visible)))
        .collect()
}

#[async_trait]
impl PoolExtension for TeamPoolExtension {
    /// Every member's shared rows for one builtin provider that are on, minus the viewer's own and
    /// minus every Restricted account none of the viewer's rows in its pool covers: with no
    /// covering row the viewer could never attempt it, so it stays out of their pool and catalog.
    /// The team owner is no exception.
    async fn list_shared(
        &self,
        cx: &AppState,
        viewer_user_id: &str,
        provider: ProviderId,
        options: ListSharedOptions,
    ) -> anyhow::Result<Vec<SharedAccount>> {
        let db = cx.pool();
        let Some(state) = load_member_state(db, viewer_user_id).await? else { return Ok(Vec::new()) };
        let rows = sqlx::query(&format!(
            "SELECT a.*, s.access AS share_access, u.name AS sharer_name, u.email AS sharer_email, o.priority AS viewer_priority
             FROM cloud_team_shares s
             JOIN upstream_accounts a ON a.id = s.account_id
             {SHARER_IS_MEMBER}
             JOIN users u ON u.id = a.user_id
             LEFT JOIN cloud_team_pool_order o ON o.account_id = a.id AND o.user_id = $2
             WHERE s.team_id = $1 AND a.provider = $3 AND a.user_id <> $2 AND {SHARE_IS_ON}
             ORDER BY s.created_at DESC, a.id"
        ))
        .bind(&state.team_id)
        .bind(viewer_user_id)
        .bind(provider.as_str())
        .fetch_all(db)
        .await?;
        let mut covered: Vec<(AccountRow, ShareInfo, Option<i32>, bool)> = Vec::new();
        for row in &rows {
            let account = AccountRow::from_row(row)?;
            let public = row.get::<String, _>("share_access") == "public";
            let Some(usage_visible) = grant(&state, &account.user_id, &account.provider, &account.id, public) else { continue };
            let share = ShareInfo {
                team_id: state.team_id.clone(),
                team_name: state.team_name.clone(),
                owner_label: user_label(row.get("sharer_name"), &row.get::<String, _>("sharer_email")),
            };
            covered.push((account, share, row.get("viewer_priority"), usage_visible));
        }
        if covered.is_empty() {
            return Ok(Vec::new());
        }

        // The core merges own and shared rows by `(priority DESC, created_at DESC)` and a
        // shared row orders on the viewer's own value. A row the viewer has never ordered must
        // sort below every own account, so it gets a value below the viewer's lowest own
        // priority for this provider (and below 0, the core's default for a fresh account),
        // decremented once per row so that the newest share stays first without depending on
        // `upstream_accounts.created_at`, which is the account's age, not the share's.
        let lowest: Option<i32> = sqlx::query_scalar("SELECT MIN(priority) FROM upstream_accounts WHERE user_id = $1 AND provider = $2")
            .bind(viewer_user_id)
            .bind(provider.as_str())
            .fetch_one(db)
            .await?;
        let mut unordered = lowest.unwrap_or(0).min(0) - 1;

        let usage = if options.usage {
            let accounts: Vec<(&AccountRow, bool)> = covered.iter().map(|(account, _, _, visible)| (account, *visible)).collect();
            borrowed_usage(db, &state, &accounts, cx.now_ms()).await?
        } else {
            HashMap::new()
        };
        let mut shared: Vec<SharedAccount> = Vec::with_capacity(covered.len());
        for (account, share, viewer_priority, _) in covered {
            let priority = viewer_priority.unwrap_or_else(|| {
                let value = unordered;
                unordered -= 1;
                value
            });
            let usage = usage.get(&account.id).cloned();
            shared.push(SharedAccount { account, priority, share, usage });
        }
        Ok(shared)
    }

    /// Other members' shared endpoints the viewer may borrow, each slug at most once: a slug
    /// two or more shares hold (`prefix_taken`) is left out entirely, every share of it, and so is
    /// an off share, which still holds its slug in that count. A slug
    /// the viewer owns themselves is not filtered here; the core resolves the viewer's
    /// namespace first.
    async fn list_shared_custom(&self, cx: &AppState, viewer_user_id: &str, options: ListSharedOptions) -> anyhow::Result<Vec<SharedCustomProvider>> {
        let db = cx.pool();
        let Some(state) = load_member_state(db, viewer_user_id).await? else { return Ok(Vec::new()) };
        let granted = lendable(&state, viewer_user_id, false);
        if granted.is_empty() {
            return Ok(Vec::new());
        }
        // The share list already decided who and what; one read fetches the full rows.
        let ids: Vec<String> = granted.iter().map(|(share, _)| share.account_id.clone()).collect();
        let rows = sqlx::query(
            "SELECT a.*, cp.id AS cp_id, cp.slug AS cp_slug, cp.name AS cp_name, cp.format AS cp_format, cp.base_url AS cp_base_url,
                    cp.count_tokens_mode AS cp_count_tokens_mode, cp.count_tokens_url AS cp_count_tokens_url, cp.models_mode AS cp_models_mode, cp.manual_models_json AS cp_manual_models_json,
                    cp.sort_order AS cp_sort_order, cp.created_at AS cp_created_at, cp.updated_at AS cp_updated_at
             FROM upstream_accounts a JOIN custom_providers cp ON cp.user_id = a.user_id AND cp.slug = a.provider
             WHERE a.id = ANY($1)",
        )
        .bind(&ids)
        .fetch_all(db)
        .await?;
        let mut found: Vec<(AccountRow, CustomProviderRow, ShareInfo, bool)> = Vec::new();
        for (share, usage_visible) in &granted {
            let Some(row) = rows.iter().find(|row| row.get::<String, _>("id") == share.account_id) else { continue };
            let account = AccountRow::from_row(row)?;
            let provider = CustomProviderRow {
                id: row.get("cp_id"),
                user_id: account.user_id.clone(),
                slug: row.get("cp_slug"),
                name: row.get("cp_name"),
                format: row.get("cp_format"),
                base_url: row.get("cp_base_url"),
                count_tokens_mode: row.get("cp_count_tokens_mode"),
                count_tokens_url: row.get("cp_count_tokens_url"),
                models_mode: row.get("cp_models_mode"),
                manual_models_json: row.get("cp_manual_models_json"),
                sort_order: row.get("cp_sort_order"),
                created_at: row.get("cp_created_at"),
                updated_at: row.get("cp_updated_at"),
            };
            let info = ShareInfo { team_id: state.team_id.clone(), team_name: state.team_name.clone(), owner_label: share.sharer_label() };
            found.push((account, provider, info, *usage_visible));
        }
        let usage = if options.usage {
            let accounts: Vec<(&AccountRow, bool)> = found.iter().map(|(account, _, _, visible)| (account, *visible)).collect();
            borrowed_usage(db, &state, &accounts, cx.now_ms()).await?
        } else {
            HashMap::new()
        };
        Ok(found
            .into_iter()
            .map(|(account, provider, share, _)| {
                let usage = usage.get(&account.id).cloned();
                SharedCustomProvider { provider, account, share, usage }
            })
            .collect())
    }

    /// Other members' shared CLI providers the viewer may borrow, by the same rules as
    /// [`Self::list_shared_custom`]: a slug either kind of share ties is lent by neither. The core
    /// builds the adapter from the sharer's row, so a borrower's request goes down the sharer's
    /// tunnel.
    async fn list_shared_cli(&self, cx: &AppState, viewer_user_id: &str, options: ListSharedOptions) -> anyhow::Result<Vec<SharedCliProvider>> {
        let db = cx.pool();
        let Some(state) = load_member_state(db, viewer_user_id).await? else { return Ok(Vec::new()) };
        let granted = lendable(&state, viewer_user_id, true);
        if granted.is_empty() {
            return Ok(Vec::new());
        }
        let ids: Vec<String> = granted.iter().map(|(share, _)| share.account_id.clone()).collect();
        let rows = sqlx::query(
            "SELECT a.*, clp.id AS clp_id, clp.device_id AS clp_device_id, clp.slug AS clp_slug, clp.name AS clp_name, clp.format AS clp_format,
                    clp.models_json AS clp_models_json, clp.models_updated_at AS clp_models_updated_at, clp.model_filter_json AS clp_model_filter_json,
                    clp.sort_order AS clp_sort_order, clp.created_at AS clp_created_at, clp.updated_at AS clp_updated_at
             FROM upstream_accounts a JOIN cli_providers clp ON clp.user_id = a.user_id AND clp.slug = a.provider
             WHERE a.id = ANY($1)",
        )
        .bind(&ids)
        .fetch_all(db)
        .await?;
        let mut found: Vec<(AccountRow, CliProviderRow, ShareInfo, bool)> = Vec::new();
        for (share, usage_visible) in &granted {
            let Some(row) = rows.iter().find(|row| row.get::<String, _>("id") == share.account_id) else { continue };
            let account = AccountRow::from_row(row)?;
            let provider = CliProviderRow {
                id: row.get("clp_id"),
                user_id: account.user_id.clone(),
                device_id: row.get("clp_device_id"),
                slug: row.get("clp_slug"),
                name: row.get("clp_name"),
                format: row.get("clp_format"),
                models_json: row.get("clp_models_json"),
                models_updated_at: row.get("clp_models_updated_at"),
                model_filter_json: row.get("clp_model_filter_json"),
                sort_order: row.get("clp_sort_order"),
                created_at: row.get("clp_created_at"),
                updated_at: row.get("clp_updated_at"),
            };
            let info = ShareInfo { team_id: state.team_id.clone(), team_name: state.team_name.clone(), owner_label: share.sharer_label() };
            found.push((account, provider, info, *usage_visible));
        }
        let usage = if options.usage {
            let accounts: Vec<(&AccountRow, bool)> = found.iter().map(|(account, _, _, visible)| (account, *visible)).collect();
            borrowed_usage(db, &state, &accounts, cx.now_ms()).await?
        } else {
            HashMap::new()
        };
        Ok(found
            .into_iter()
            .map(|(account, provider, share, _)| {
                let usage = usage.get(&account.id).cloned();
                SharedCliProvider { provider, account, share, usage }
            })
            .collect())
    }

    async fn reserve_attempt(&self, cx: &AppState, ctx: ReserveContext<'_>, candidate: &RoutingCandidate) -> anyhow::Result<ReserveOutcome> {
        let db = cx.pool();
        let now = cx.now_ms();
        let state = load_member_state(db, ctx.user_id).await?;
        let share = state.as_ref().and_then(|state| state.shares.iter().find(|share| share.account_id == candidate.account.id));
        let (Some(state), Some(share)) = (state.as_ref(), share) else {
            // A borrowed row (`share` is set only for rows this extension handed the core)
            // that the caller's team no longer shares — they left, were removed, the share was
            // withdrawn or its sharer left — is not theirs to attempt. Everything else,
            // including their own unshared accounts, is ungoverned.
            return Ok(if candidate.share.is_some() { ReserveOutcome::Skip } else { ReserveOutcome::Ungoverned });
        };
        let own = share.sharer_user_id == ctx.user_id;
        // A slug two shares hold resolves for no borrower: a rename landed it between the
        // candidate list and this attempt.
        if share.prefix_taken && !own {
            return Ok(ReserveOutcome::Skip);
        }
        // An off share is its sharer's private account again, the team owner's included, and
        // nobody else's: a borrower's candidate list was built before it went off.
        if share.off_since.is_some() {
            return Ok(if own { ReserveOutcome::Ungoverned } else { ReserveOutcome::Skip });
        }
        // No row governs what a sharer shares themselves, the team owner's included.
        if own {
            return Ok(ReserveOutcome::Ungoverned);
        }
        let target = AttemptTarget {
            sharer_user_id: &share.sharer_user_id,
            provider: &candidate.account.provider,
            account_id: &candidate.account.id,
            upstream_model: ctx.upstream_model,
        };
        let limits = matching_limits(&state.limits, &target);
        // On a Restricted share rows are the grant: with nothing of theirs in its pool covering
        // this account and model, the caller has no access to it, the team owner included. A
        // Public share needs no row; whatever matches still applies as a ceiling.
        if limits.is_empty() && !share.public {
            return Ok(ReserveOutcome::Skip);
        }
        // A cap bounds everyone but its sharer, the team owner included, and grants nothing.
        let caps = caps_on(db, &state.team_id, &[share.account_id.as_str()]).await?;
        let governing: Vec<&LimitRow> = limits.into_iter().chain(caps.iter()).collect();
        let usd: Vec<&LimitRow> = governing.iter().copied().filter(|limit| limit.kind == LimitKind::Usd).collect();
        if !usd.is_empty() {
            let spent = limits_used(db, &usd, &state.facts, now).await?;
            if usd.iter().any(|limit| spent.get(&limit.id).copied().unwrap_or(0.0) >= limit.ceiling) {
                return Ok(ReserveOutcome::Skip);
            }
        }
        let charges: Vec<&LimitRow> = governing.iter().copied().filter(|limit| limit.kind == LimitKind::Requests).collect();
        let Some(reservations) = reserve_charges(db, &charges, now).await? else {
            return Ok(ReserveOutcome::Skip);
        };
        Ok(ReserveOutcome::Admitted(Box::new(TeamLease { db: db.clone(), reservations, settled: AtomicBool::new(false) })))
    }

    /// Backs the core's `PUT …/accounts/order` for a shared row; `false` when the row is not
    /// shared with the viewer, or is off.
    async fn set_shared_priority(&self, cx: &AppState, viewer_user_id: &str, account_id: &str, priority: i32) -> anyhow::Result<bool> {
        let affected = sqlx::query(&format!(
            "INSERT INTO cloud_team_pool_order (user_id, account_id, priority)
             SELECT m.user_id, s.account_id, $1
             FROM cloud_team_members m
             JOIN cloud_team_shares s ON s.team_id = m.team_id AND s.account_id = $2
             JOIN upstream_accounts a ON a.id = s.account_id AND a.user_id <> m.user_id
             {SHARER_IS_MEMBER}
             WHERE m.user_id = $3 AND {SHARE_IS_ON}
             ON CONFLICT (user_id, account_id) DO UPDATE SET priority = excluded.priority"
        ))
        .bind(priority)
        .bind(account_id)
        .bind(viewer_user_id)
        .execute(cx.pool())
        .await?
        .rows_affected();
        Ok(affected > 0)
    }

    /// Bars on the viewer's own shared rows: one `Cap` bar per cap with what the team has used of
    /// it. No row governs a sharer's own account (docs/teams.md § Scope), so there is no allowance
    /// bar. Unshared rows get nothing.
    async fn own_bars(
        &self,
        cx: &AppState,
        viewer_user_id: &str,
        provider: ProviderId,
        account_ids: &[String],
    ) -> anyhow::Result<HashMap<String, Vec<UsageWindow>>> {
        if account_ids.is_empty() {
            return Ok(HashMap::new());
        }
        let db = cx.pool();
        let Some(state) = load_member_state(db, viewer_user_id).await? else { return Ok(HashMap::new()) };
        // An off share governs nobody, so its sharer's row gets no team bars (docs/teams.md
        // § Core dependency).
        let rows = sqlx::query(&format!(
            "SELECT a.* FROM cloud_team_shares s JOIN upstream_accounts a ON a.id = s.account_id
             WHERE s.team_id = $1 AND a.user_id = $2 AND a.provider = $3 AND a.id = ANY($4) AND {SHARE_IS_ON}"
        ))
        .bind(&state.team_id)
        .bind(viewer_user_id)
        .bind(provider.as_str())
        .bind(account_ids)
        .fetch_all(db)
        .await?;
        if rows.is_empty() {
            return Ok(HashMap::new());
        }
        let accounts: Vec<AccountRow> = rows.iter().map(AccountRow::from_row).collect::<Result<_, _>>()?;
        bars(db, &state, &accounts.iter().collect::<Vec<_>>(), false, cx.now_ms()).await
    }

    /// Names for the Logs page: only accounts the viewer's team currently shares, whose sharer
    /// is still a member, and not the viewer's own. A share withdrawn since the request ran is
    /// left out on purpose, so the core falls back to the label stored on the row and the
    /// sharer's live label never reaches a former member.
    async fn label_shared(&self, cx: &AppState, viewer_user_id: &str, account_ids: &[String]) -> anyhow::Result<HashMap<String, SharedLabel>> {
        let mut labels = HashMap::new();
        if account_ids.is_empty() {
            return Ok(labels);
        }
        let rows = sqlx::query(&format!(
            "SELECT a.id, a.custom_label, a.label, u.name AS owner_name, u.email AS owner_email
             FROM cloud_team_members m
             JOIN cloud_team_shares s ON s.team_id = m.team_id
             JOIN upstream_accounts a ON a.id = s.account_id AND a.user_id <> m.user_id
             {SHARER_IS_MEMBER}
             JOIN users u ON u.id = a.user_id
             WHERE m.user_id = $1 AND a.id = ANY($2)"
        ))
        .bind(viewer_user_id)
        .bind(account_ids)
        .fetch_all(cx.pool())
        .await?;
        for row in rows {
            let custom: Option<String> = row.get("custom_label");
            let label: Option<String> = row.get("label");
            let owner_email: String = row.get("owner_email");
            if let Some(label) = custom.filter(|v| !v.is_empty()).or(label.filter(|v| !v.is_empty())) {
                labels.insert(row.get::<String, _>("id"), SharedLabel { label, owner_label: user_label(row.get("owner_name"), &owner_email) });
            }
        }
        Ok(labels)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn formats_amounts_like_the_web_shell() {
        assert_eq!(amount(2.5, LimitKind::Usd), "$2.5");
        assert_eq!(amount(10.0, LimitKind::Usd), "$10");
        assert_eq!(amount(2.0, LimitKind::Requests), "2");
        assert_eq!(amount(100.0, LimitKind::Requests), "100");
        assert_eq!(amount(1500.0, LimitKind::Requests), "1.5k");
        assert_eq!(amount(3_000_000.0, LimitKind::Requests), "3M");
        assert_eq!(amount(1500.0, LimitKind::Usd), "$1.5k");
    }

    use crate::teams::limits::{LimitInput, LimitInterval};
    use crate::teams::store::{create_team, replace_limits, TeamRow};
    use crate::test_support::{test_pool, mock_state, seed_account, seed_named_user, skip_without_db};
    use serde_json::json;
    use kano_proxy_core::providers::registry::get_adapter;

    /// The extension reads the clock itself (`AppState::now_ms`), so the fixtures seed against
    /// the same instant instead of a frozen one: a seeded log must fall inside the window the
    /// extension will compute.
    fn now_ms() -> i64 {
        kano_proxy_core::app::now_ms()
    }

    fn input(scope: &str, kind: LimitKind, interval: LimitInterval, ceiling: f64) -> LimitInput {
        LimitInput { id: None, revision: None, reset_at: None, utc_offset_minutes: None, scope: scope.into(), kind, interval, ceiling }
    }

    async fn fixture() -> Option<(AppState, TeamRow)> {
        let pool = test_pool().await?;
        let now = now_ms();
        seed_named_user(&pool, "owner", "owner@example.test", Some("Owner Person")).await;
        seed_named_user(&pool, "member", "member@example.test", None).await;
        seed_named_user(&pool, "outsider", "outsider@example.test", Some("Outsider")).await;
        for (id, user, provider, label, priority, created) in [
            ("acct_1", "owner", "claude-code", "One", 0, "2026-01-01T00:00:00.000Z"),
            ("acct_2", "owner", "claude-code", "Two", 0, "2026-01-02T00:00:00.000Z"),
            ("acct_private", "owner", "claude-code", "Private", 5, "2026-01-03T00:00:00.000Z"),
            ("acct_codex", "owner", "codex", "Codex", 0, "2026-01-04T00:00:00.000Z"),
            ("acct_member", "member", "claude-code", "Mine", 3, "2026-01-05T00:00:00.000Z"),
        ] {
            seed_account(&pool, id, user, provider, label, priority, created).await;
        }
        let team = create_team(&pool, "owner", "Kano", now).await.expect("create").expect("team");
        sqlx::query("INSERT INTO cloud_team_members (team_id, user_id, role, joined_at) VALUES ($1, 'member', 'member', $2)")
            .bind(&team.id)
            .bind(now)
            .execute(&pool)
            .await
            .expect("add member");
        // Distinct share timestamps: acct_2 is the newest share.
        for (account, at) in [("acct_1", now - 1000), ("acct_2", now), ("acct_codex", now)] {
            sqlx::query("INSERT INTO cloud_team_shares (team_id, account_id, created_at) VALUES ($1, $2, $3)")
                .bind(&team.id)
                .bind(account)
                .bind(at)
                .execute(&pool)
                .await
                .expect("share");
        }
        // Every share is Restricted, so rows are the grant: without one the member would see and
        // reach nothing. A pool row far out of reach stands in for "unrestricted".
        sqlx::query(
            "INSERT INTO cloud_team_limits (id, team_id, member_user_id, scope, kind, \"interval\", ceiling)
             VALUES ('l_default', $1, 'member', 'pool:owner', 'requests', 'monthly', 1000000)",
        )
        .bind(&team.id)
        .execute(&pool)
        .await
        .expect("default limit");
        let (state, _transport) = mock_state(pool);
        Some((state, team))
    }

    async fn account(state: &AppState, id: &str) -> AccountRow {
        let row = sqlx::query("SELECT * FROM upstream_accounts WHERE id = $1").bind(id).fetch_one(state.pool()).await.expect("account");
        AccountRow::from_row(&row).expect("row")
    }

    async fn candidate(state: &AppState, team: &TeamRow, account_id: &str, model: &str, shared: bool) -> RoutingCandidate {
        let account = account(state, account_id).await;
        // A shared endpoint resolves through its sharer's custom provider row, as in the core.
        let (adapter, custom_provider) = match ProviderId::parse(&account.provider) {
            Some(provider) => (get_adapter(provider), None),
            None => {
                let row = kano_proxy_core::db::custom_providers::get_custom_provider_by_slug(state.pool(), &account.user_id, &account.provider)
                    .await
                    .expect("custom provider")
                    .expect("an endpoint");
                (kano_proxy_core::routing::candidates::custom_provider_adapter(&row), Some(row))
            }
        };
        RoutingCandidate {
            provider: account.provider.clone(),
            upstream_model: model.to_string(),
            is_builtin: custom_provider.is_none(),
            custom_provider,
            adapter,
            account,
            share: shared.then(|| ShareInfo { team_id: team.id.clone(), team_name: "Kano".into(), owner_label: "Owner".into() }),
        }
    }

    async fn attempt(state: &AppState, team: &TeamRow, user: &str, account_id: &str, model: &str, shared: bool) -> ReserveOutcome {
        let candidate = candidate(state, team, account_id, model, shared).await;
        TeamPoolExtension::new()
            .reserve_attempt(state, ReserveContext { user_id: user, upstream_model: model }, &candidate)
            .await
            .expect("reserve")
    }

    fn is_lease(outcome: &ReserveOutcome) -> bool {
        matches!(outcome, ReserveOutcome::Admitted(_))
    }

    async fn settle_outcome(outcome: ReserveOutcome, lease_outcome: LeaseOutcome) {
        let ReserveOutcome::Admitted(lease) = outcome else { panic!("expected a lease") };
        lease.settle(lease_outcome).await.expect("settle");
    }

    async fn ledger(state: &AppState, want: &str) -> i64 {
        sqlx::query_scalar("SELECT COUNT(*) FROM cloud_team_requests WHERE state = $1").bind(want).fetch_one(state.pool()).await.expect("count")
    }

    async fn shared_ids(state: &AppState, viewer: &str, provider: ProviderId) -> Vec<String> {
        TeamPoolExtension::new()
            .list_shared(state, viewer, provider, ListSharedOptions::default())
            .await
            .expect("list")
            .into_iter()
            .map(|row| row.account.id)
            .collect()
    }

    #[tokio::test]
    async fn offers_the_teams_shared_rows_to_a_member_with_the_owners_label() {
        let Some((state, _team)) = fixture().await else { return skip_without_db() };
        let shared = TeamPoolExtension::new()
            .list_shared(&state, "member", ProviderId::ClaudeCode, ListSharedOptions::default())
            .await
            .expect("list");
        assert_eq!(shared.iter().map(|row| row.account.id.clone()).collect::<Vec<_>>(), ["acct_2", "acct_1"]);
        assert_eq!(shared[0].share.owner_label, "Owner Person");
        // Unshared rows and other providers never appear.
        assert!(!shared.iter().any(|row| row.account.id == "acct_private"));
        assert_eq!(shared_ids(&state, "member", ProviderId::Codex).await, ["acct_codex"]);
        // Never the viewer's own rows, and nothing at all to a non-member.
        assert!(shared_ids(&state, "owner", ProviderId::ClaudeCode).await.is_empty());
        assert!(shared_ids(&state, "outsider", ProviderId::ClaudeCode).await.is_empty());
    }

    #[tokio::test]
    async fn sorts_unordered_shares_below_every_own_account_newest_share_first() {
        let Some((state, _team)) = fixture().await else { return skip_without_db() };
        let shared = TeamPoolExtension::new()
            .list_shared(&state, "member", ProviderId::ClaudeCode, ListSharedOptions::default())
            .await
            .expect("list");
        assert_eq!(shared.iter().map(|row| (row.account.id.as_str(), row.priority)).collect::<Vec<_>>(), [("acct_2", -1), ("acct_1", -2)]);
        // A negative own priority still leaves room underneath.
        sqlx::query("UPDATE upstream_accounts SET priority = -4 WHERE id = 'acct_member'").execute(state.pool()).await.expect("update");
        let shared = TeamPoolExtension::new()
            .list_shared(&state, "member", ProviderId::ClaudeCode, ListSharedOptions::default())
            .await
            .expect("list");
        assert_eq!(shared.iter().map(|row| row.priority).collect::<Vec<_>>(), [-5, -6]);
    }

    #[tokio::test]
    async fn uses_the_viewers_stored_priority_verbatim_and_orders_the_rest_below_their_own() {
        let Some((state, _team)) = fixture().await else { return skip_without_db() };
        // A priority above every row of both pools sorts first.
        assert!(TeamPoolExtension::new().set_shared_priority(&state, "member", "acct_1", 4).await.expect("set priority"));
        let shared: Vec<(String, i32)> = TeamPoolExtension::new()
            .list_shared(&state, "member", ProviderId::ClaudeCode, ListSharedOptions::default())
            .await
            .expect("list")
            .into_iter()
            .map(|row| (row.account.id, row.priority))
            .collect();
        assert_eq!(shared, [("acct_2".to_string(), -1), ("acct_1".to_string(), 4)]);
    }

    #[tokio::test]
    async fn refuses_a_priority_for_a_row_that_is_not_shared_with_the_viewer() {
        let Some((state, _team)) = fixture().await else { return skip_without_db() };
        let extension = TeamPoolExtension::new();
        assert!(!extension.set_shared_priority(&state, "member", "acct_private", 1).await.expect("set priority"));
        assert!(!extension.set_shared_priority(&state, "outsider", "acct_1", 1).await.expect("set priority"));
        // The owner reorders their own row through the core's own pool, not here.
        assert!(!extension.set_shared_priority(&state, "owner", "acct_1", 1).await.expect("set priority"));
        let rows: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM cloud_team_pool_order").fetch_one(state.pool()).await.expect("count");
        assert_eq!(rows, 0);
        // The viewer's own row is upserted, never duplicated.
        assert!(extension.set_shared_priority(&state, "member", "acct_1", 2).await.expect("set priority"));
        assert!(extension.set_shared_priority(&state, "member", "acct_1", 7).await.expect("set priority"));
        let stored: Vec<(String, String, i32)> = sqlx::query_as("SELECT user_id, account_id, priority FROM cloud_team_pool_order")
            .fetch_all(state.pool())
            .await
            .expect("rows");
        assert_eq!(stored, [("member".to_string(), "acct_1".to_string(), 7)]);
    }

    #[tokio::test]
    async fn shows_a_member_only_the_shared_accounts_one_of_their_rows_covers() {
        let Some((state, team)) = fixture().await else { return skip_without_db() };
        let now = now_ms();
        replace_limits(state.pool(), &team.id, "owner", "member", &[], now).await.expect("clear limits");
        assert!(shared_ids(&state, "member", ProviderId::ClaudeCode).await.is_empty());
        assert!(shared_ids(&state, "member", ProviderId::Codex).await.is_empty());
        // A model row opens its account alone; a provider row opens that provider.
        replace_limits(
            state.pool(),
            &team.id,
            "owner",
            "member",
            &[
                input("model:acct_1/claude-sonnet-4", LimitKind::Requests, LimitInterval::Daily, 5.0),
                input("pool:owner/codex", LimitKind::Usd, LimitInterval::Monthly, 10.0),
            ],
            now,
        )
        .await
        .expect("set limits");
        assert_eq!(shared_ids(&state, "member", ProviderId::ClaudeCode).await, ["acct_1"]);
        assert_eq!(shared_ids(&state, "member", ProviderId::Codex).await, ["acct_codex"]);
        let shared = TeamPoolExtension::new()
            .list_shared(&state, "member", ProviderId::ClaudeCode, ListSharedOptions::default())
            .await
            .expect("list");
        assert_eq!(shared[0].priority, -1);
    }

    #[tokio::test]
    async fn hands_the_member_their_own_allowance_bars_only_when_asked() {
        let Some((state, team)) = fixture().await else { return skip_without_db() };
        let now = now_ms();
        let db = state.pool();
        sqlx::query("DELETE FROM cloud_team_limits WHERE id = 'l_default'").execute(db).await.expect("clear");
        for (id, scope, kind, interval, ceiling) in [
            ("l_team", "pool:owner", "requests", "monthly", 100.0),
            ("l_model", "model:acct_1/claude-sonnet-4", "usd", "weekly", 10.0),
            ("l_codex", "pool:owner/codex", "requests", "daily", 5.0),
        ] {
            sqlx::query(
                "INSERT INTO cloud_team_limits (id, team_id, member_user_id, scope, kind, \"interval\", ceiling) VALUES ($1, $2, 'member', $3, $4, $5, $6)",
            )
            .bind(id)
            .bind(&team.id)
            .bind(scope)
            .bind(kind)
            .bind(interval)
            .bind(ceiling)
            .execute(db)
            .await
            .expect("limit");
        }
        let month = crate::teams::windows::window_start(LimitInterval::Monthly, now);
        for (id, state_name) in [("r1", "consumed"), ("r2", "reserved")] {
            sqlx::query(
                "INSERT INTO cloud_team_requests (id, limit_id, member_user_id, window_start, state, created_at) VALUES ($1, 'l_team', 'member', $2, $3, $4)",
            )
            .bind(id)
            .bind(month)
            .bind(state_name)
            .bind(now)
            .execute(db)
            .await
            .expect("ledger");
        }
        sqlx::query(
            "INSERT INTO request_logs (id, user_id, provider, model, account_id, status_code, latency_ms, cost, created_at)
             VALUES ('log1', 'member', 'claude-code', 'claude-code/claude-sonnet-4', 'acct_1', 200, 1, 2.5, $1)",
        )
        .bind(iso_from_ms(now))
        .execute(db)
        .await
        .expect("log");

        // Routing's call carries no bars at all.
        let routing = TeamPoolExtension::new()
            .list_shared(&state, "member", ProviderId::ClaudeCode, ListSharedOptions::default())
            .await
            .expect("list");
        assert!(routing.iter().all(|row| row.usage.is_none()));

        let shared = TeamPoolExtension::new()
            .list_shared(&state, "member", ProviderId::ClaudeCode, ListSharedOptions { usage: true })
            .await
            .expect("list");
        let bars = |id: &str| {
            shared
                .iter()
                .find(|row| row.account.id == id)
                .and_then(|row| row.usage.clone())
                .map(|usage| {
                    usage
                        .windows
                        .iter()
                        .map(|w| (w.label.clone(), w.value.clone().unwrap_or_default(), w.utilization.unwrap_or_default().round() as i64))
                        .collect::<Vec<_>>()
                })
                .unwrap_or_default()
        };
        assert_eq!(
            bars("acct_1"),
            [("Usage".to_string(), "$2.5 / $10".to_string(), 25), ("Request".to_string(), "2 / 100".to_string(), 2)]
        );
        // acct_2 is governed by the pool row only; the model row belongs to acct_1.
        assert_eq!(bars("acct_2").iter().map(|b| b.1.clone()).collect::<Vec<_>>(), ["2 / 100"]);
        let codex = TeamPoolExtension::new()
            .list_shared(&state, "member", ProviderId::Codex, ListSharedOptions { usage: true })
            .await
            .expect("list");
        let windows = codex[0].usage.clone().expect("usage").windows;
        assert_eq!(
            windows.iter().map(|w| (w.value.clone().unwrap_or_default(), w.resets_at.is_some())).collect::<Vec<_>>(),
            [("2 / 100".to_string(), true), ("0 / 5".to_string(), true)]
        );
    }

    /// Replaces the member's grant with exactly these rows.
    async fn member_rows(state: &AppState, team: &TeamRow, rows: &[(&str, &str, &str, f64)]) {
        sqlx::query("DELETE FROM cloud_team_limits WHERE member_user_id = 'member'").execute(state.pool()).await.expect("clear");
        for (i, (scope, kind, interval, ceiling)) in rows.iter().enumerate() {
            sqlx::query(
                "INSERT INTO cloud_team_limits (id, team_id, member_user_id, scope, kind, \"interval\", ceiling) VALUES ($1, $2, 'member', $3, $4, $5, $6)",
            )
            .bind(format!("l_{i}"))
            .bind(&team.id)
            .bind(scope)
            .bind(kind)
            .bind(interval)
            .bind(ceiling)
            .execute(state.pool())
            .await
            .expect("limit");
        }
    }

    #[tokio::test]
    async fn an_unlimited_row_shows_the_accounts_stored_windows_and_draws_no_allowance_bar() {
        let Some((state, team)) = fixture().await else { return skip_without_db() };
        let db = state.pool();
        // Unlimited on acct_1 only; acct_2 is reached through a counted team row.
        member_rows(&state, &team, &[("account:acct_1", "unlimited", "total", 0.0), ("pool:owner", "requests", "monthly", 100.0)]).await;
        let snapshot = json!({
            "windows": [
                { "label": "5h", "utilization": 2.0, "resets_at": "2026-09-20T09:00:00.000Z" },
                { "label": "Week", "utilization": 56.0, "resets_at": null },
            ],
            "account": { "email": "owner-seat@example.com" },
            "error": "usage 429",
            "stale": false,
            "edgeBlocked": false,
        });
        sqlx::query("UPDATE upstream_accounts SET usage_snapshot_json = $1 WHERE id IN ('acct_1', 'acct_2')")
            .bind(snapshot.to_string())
            .execute(db)
            .await
            .expect("snapshot");

        let shared = TeamPoolExtension::new()
            .list_shared(&state, "member", ProviderId::ClaudeCode, ListSharedOptions { usage: true })
            .await
            .expect("list");
        let labels = |id: &str| -> Vec<String> {
            let row = shared.iter().find(|row| row.account.id == id).expect("row");
            row.usage.clone().map(|u| u.windows.into_iter().map(|w| w.label).collect()).unwrap_or_default()
        };
        // The team row still counts on acct_1, so its bar stays; the unlimited row adds none
        // of its own and brings the account's windows.
        assert_eq!(labels("acct_1"), ["Request", "5h", "Week"]);
        assert_eq!(labels("acct_2"), ["Request"]);
        let full = shared.iter().find(|row| row.account.id == "acct_1").expect("row").usage.clone().expect("usage");
        assert_eq!(full.windows[2].utilization, Some(56.0));

        // Routing never asks for bars, unlimited or not.
        let routing = TeamPoolExtension::new()
            .list_shared(&state, "member", ProviderId::ClaudeCode, ListSharedOptions::default())
            .await
            .expect("list");
        assert!(routing.iter().all(|row| row.usage.is_none()));
    }

    #[tokio::test]
    async fn the_owners_codex_credits_go_to_the_members_who_see_its_windows_and_no_one_else() {
        let Some((state, team)) = fixture().await else { return skip_without_db() };
        sqlx::query("UPDATE upstream_accounts SET usage_snapshot_json = $1 WHERE id = 'acct_codex'")
            .bind(json!({ "windows": [{ "label": "Week", "utilization": 100.0, "resets_at": null }] }).to_string())
            .execute(state.pool())
            .await
            .expect("snapshot");
        let codex_usage = || async {
            TeamPoolExtension::new()
                .list_shared(&state, "member", ProviderId::Codex, ListSharedOptions { usage: true })
                .await
                .expect("list")
                .remove(0)
                .usage
                .expect("usage")
        };
        let labels = |usage: &AccountUsage| usage.windows.iter().map(|w| w.label.clone()).collect::<Vec<_>>();

        // The fixture's counted team row: the member's own bar, and neither the account's windows
        // nor its credits.
        let counted = codex_usage().await;
        assert_eq!(labels(&counted), ["Request"]);
        assert!(!counted.show_credits);

        // Unlimited on the account beside a counted team row, the usual setup: the member's own
        // bar, then the account's windows, and its credits with them.
        member_rows(&state, &team, &[("account:acct_codex", "unlimited", "total", 0.0), ("pool:owner", "requests", "monthly", 100.0)]).await;
        let unlimited = codex_usage().await;
        assert_eq!(labels(&unlimited), ["Request", "Week"]);
        assert!(unlimited.show_credits);
    }

    #[tokio::test]
    async fn an_unlimited_row_is_a_grant_that_reserves_nothing_and_never_lifts_another_rows_ceiling() {
        let Some((state, team)) = fixture().await else { return skip_without_db() };
        member_rows(&state, &team, &[("account:acct_1", "unlimited", "total", 0.0)]).await;
        // It opens its own account and nothing else, and leaves no ledger behind.
        for _ in 0..3 {
            settle_outcome(attempt(&state, &team, "member", "acct_1", "claude-sonnet-4", true).await, LeaseOutcome::Consumed).await;
        }
        assert!(matches!(attempt(&state, &team, "member", "acct_2", "claude-sonnet-4", true).await, ReserveOutcome::Skip));
        assert_eq!(shared_ids(&state, "member", ProviderId::ClaudeCode).await, ["acct_1"]);
        let ledger: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM cloud_team_requests").fetch_one(state.pool()).await.expect("count");
        assert_eq!(ledger, 0);

        // Limits are cumulative: a counted row that also matches still has the last word.
        member_rows(&state, &team, &[("account:acct_1", "unlimited", "total", 0.0), ("pool:owner", "requests", "monthly", 1.0)]).await;
        settle_outcome(attempt(&state, &team, "member", "acct_1", "claude-sonnet-4", true).await, LeaseOutcome::Consumed).await;
        assert!(matches!(attempt(&state, &team, "member", "acct_1", "claude-sonnet-4", true).await, ReserveOutcome::Skip));
    }

    #[tokio::test]
    async fn gives_a_sharer_only_cap_bars_on_the_accounts_they_lend() {
        let Some((state, team)) = fixture().await else { return skip_without_db() };
        // A legacy self row on their own share (cloud_0006 deleted these) draws nothing.
        sqlx::query(
            "INSERT INTO cloud_team_limits (id, team_id, member_user_id, scope, kind, \"interval\", ceiling)
             VALUES ('l_own', $1, 'owner', 'account:acct_1', 'requests', 'monthly', 50)",
        )
        .bind(&team.id)
        .execute(state.pool())
        .await
        .expect("limit");
        let ids = ["acct_1".to_string(), "acct_2".to_string(), "acct_private".to_string()];
        assert!(TeamPoolExtension::new().own_bars(&state, "owner", ProviderId::ClaudeCode, &ids).await.expect("bars").is_empty());
        let cap = input("share:acct_2", LimitKind::Requests, LimitInterval::Monthly, 50.0);
        crate::teams::store::set_caps(state.pool(), &team.id, "owner", "acct_2", &[cap], now_ms(), &[]).await.expect("cap");
        let bars = TeamPoolExtension::new().own_bars(&state, "owner", ProviderId::ClaudeCode, &ids).await.expect("bars");
        assert_eq!(bars.keys().collect::<Vec<_>>(), ["acct_2"]);
        assert_eq!(
            bars["acct_2"].iter().map(|w| (w.label.clone(), w.value.clone().unwrap_or_default())).collect::<Vec<_>>(),
            [("Cap".to_string(), "0 / 50".to_string())]
        );
        // A member asking about the owner's ids gets nothing: those are not their own rows.
        assert!(TeamPoolExtension::new().own_bars(&state, "member", ProviderId::ClaudeCode, &["acct_2".to_string()]).await.expect("bars").is_empty());
    }

    #[tokio::test]
    async fn names_only_accounts_currently_shared_with_the_viewers_team() {
        let Some((state, _team)) = fixture().await else { return skip_without_db() };
        let db = state.pool();
        sqlx::query("UPDATE upstream_accounts SET custom_label = 'Team Claude' WHERE id = 'acct_1'").execute(db).await.expect("label");
        sqlx::query("DELETE FROM cloud_team_shares WHERE account_id = 'acct_2'").execute(db).await.expect("unshare");
        let ids: Vec<String> = ["acct_1", "acct_2", "acct_private", "acct_member", "acct_codex"].into_iter().map(String::from).collect();
        let labels = TeamPoolExtension::new().label_shared(&state, "member", &ids).await.expect("labels");
        let mut entries: Vec<(String, String, String)> =
            labels.into_iter().map(|(id, label)| (id, label.label, label.owner_label)).collect();
        entries.sort();
        assert_eq!(
            entries,
            [
                ("acct_1".to_string(), "Team Claude".to_string(), "Owner Person".to_string()),
                ("acct_codex".to_string(), "Codex".to_string(), "Owner Person".to_string()),
            ]
        );
        // The owner's own rows are theirs already; a non-member gets nothing.
        assert!(TeamPoolExtension::new().label_shared(&state, "owner", &["acct_1".to_string()]).await.expect("labels").is_empty());
        assert!(TeamPoolExtension::new().label_shared(&state, "outsider", &["acct_1".to_string()]).await.expect("labels").is_empty());
        assert!(TeamPoolExtension::new().label_shared(&state, "member", &[]).await.expect("labels").is_empty());
    }

    #[tokio::test]
    async fn does_not_govern_an_account_that_is_not_shared() {
        let Some((state, team)) = fixture().await else { return skip_without_db() };
        assert!(matches!(attempt(&state, &team, "member", "acct_member", "claude-sonnet-4", false).await, ReserveOutcome::Ungoverned));
        assert!(matches!(attempt(&state, &team, "owner", "acct_private", "claude-sonnet-4", false).await, ReserveOutcome::Ungoverned));
        // Even with limits on the books, an unshared account stays ungoverned.
        replace_limits(state.pool(), &team.id, "owner", "member", &[input("pool:owner", LimitKind::Requests, LimitInterval::Daily, 0.0)], now_ms())
            .await
            .expect("set limits");
        assert!(matches!(attempt(&state, &team, "member", "acct_member", "claude-sonnet-4", false).await, ReserveOutcome::Ungoverned));
    }

    #[tokio::test]
    async fn skips_a_shared_account_no_row_of_the_member_covers() {
        let Some((state, team)) = fixture().await else { return skip_without_db() };
        let now = now_ms();
        replace_limits(state.pool(), &team.id, "owner", "member", &[], now).await.expect("clear");
        assert!(matches!(attempt(&state, &team, "member", "acct_1", "claude-sonnet-4", true).await, ReserveOutcome::Skip));
        assert!(matches!(attempt(&state, &team, "member", "acct_codex", "gpt-5", true).await, ReserveOutcome::Skip));
        // A row on another provider grants nothing here, and everything there.
        replace_limits(state.pool(), &team.id, "owner", "member", &[input("pool:owner/codex", LimitKind::Requests, LimitInterval::Daily, 5.0)], now)
            .await
            .expect("set limits");
        assert!(matches!(attempt(&state, &team, "member", "acct_1", "claude-sonnet-4", true).await, ReserveOutcome::Skip));
        assert!(is_lease(&attempt(&state, &team, "member", "acct_codex", "gpt-5", true).await));
    }

    #[tokio::test]
    async fn never_governs_the_team_owner_on_their_own_share() {
        let Some((state, team)) = fixture().await else { return skip_without_db() };
        assert!(matches!(attempt(&state, &team, "owner", "acct_1", "claude-sonnet-4", false).await, ReserveOutcome::Ungoverned));
        assert_eq!(ledger(&state, "consumed").await, 0);
    }

    #[tokio::test]
    async fn counts_every_matching_scope_and_compensates_a_partial_reservation() {
        let Some((state, team)) = fixture().await else { return skip_without_db() };
        let now = now_ms();
        replace_limits(
            state.pool(),
            &team.id,
            "owner",
            "member",
            &[
                input("pool:owner", LimitKind::Requests, LimitInterval::Monthly, 1.0),
                input("account:acct_1", LimitKind::Requests, LimitInterval::Daily, 5.0),
            ],
            now,
        )
        .await
        .expect("set limits");
        let outcome = attempt(&state, &team, "member", "acct_1", "claude-sonnet-4", true).await;
        assert!(is_lease(&outcome));
        // Both matching rows were charged by the one attempt.
        settle_outcome(outcome, LeaseOutcome::Consumed).await;
        assert_eq!(ledger(&state, "consumed").await, 2);
        // The team row alone closes the other shared account.
        assert!(matches!(attempt(&state, &team, "member", "acct_2", "claude-sonnet-4", true).await, ReserveOutcome::Skip));
        // On acct_1 the account row still has room, so its reservation is made and then
        // compensated when the team row refuses; nothing stays reserved.
        assert!(matches!(attempt(&state, &team, "member", "acct_1", "claude-sonnet-4", true).await, ReserveOutcome::Skip));
        assert_eq!(ledger(&state, "reserved").await, 0);
        assert_eq!(ledger(&state, "released").await, 1);
        // The member's own account still serves.
        assert!(matches!(attempt(&state, &team, "member", "acct_member", "claude-sonnet-4", false).await, ReserveOutcome::Ungoverned));
    }

    #[tokio::test]
    async fn skips_before_any_upstream_call_when_a_usd_limit_is_reached() {
        let Some((state, team)) = fixture().await else { return skip_without_db() };
        let now = now_ms();
        let db = state.pool();
        replace_limits(db, &team.id, "owner", "member", &[input("pool:owner", LimitKind::Usd, LimitInterval::Monthly, 1.5)], now).await.expect("set limits");
        let log = |id: &'static str, account: &'static str, cost: f64| {
            let db = db.clone();
            async move {
                sqlx::query(
                    "INSERT INTO request_logs (id, user_id, provider, model, account_id, status_code, latency_ms, cost, created_at)
                     VALUES ($1, 'member', 'claude-code', 'claude-code/claude-sonnet-4', $2, 200, 1, $3, $4)",
                )
                .bind(id)
                .bind(account)
                .bind(cost)
                .bind(iso_from_ms(now_ms()))
                .execute(&db)
                .await
                .expect("log");
            }
        };
        log("log_1", "acct_1", 1.0).await;
        assert!(is_lease(&attempt(&state, &team, "member", "acct_2", "claude-sonnet-4", true).await));
        log("log_2", "acct_2", 0.5).await;
        assert!(matches!(attempt(&state, &team, "member", "acct_1", "claude-sonnet-4", true).await, ReserveOutcome::Skip));
        // Spend on the member's own account never counts against a team limit.
        sqlx::query("DELETE FROM request_logs WHERE id = 'log_2'").execute(db).await.expect("delete");
        log("log_own", "acct_member", 9.0).await;
        assert!(is_lease(&attempt(&state, &team, "member", "acct_1", "claude-sonnet-4", true).await));
    }

    #[tokio::test]
    async fn reaches_a_model_usd_ceiling_from_the_canonical_ids_the_core_logs() {
        let Some((state, team)) = fixture().await else { return skip_without_db() };
        let now = now_ms();
        let db = state.pool();
        replace_limits(
            db,
            &team.id,
            "owner",
            "member",
            &[
                input("model:acct_1/claude-sonnet-4", LimitKind::Usd, LimitInterval::Daily, 2.0),
                input("pool:owner/claude-code", LimitKind::Usd, LimitInterval::Daily, 100.0),
            ],
            now,
        )
        .await
        .expect("set limits");
        for (id, model, cost) in [("log_sonnet", "claude-code/claude-sonnet-4", 2.0), ("log_opus", "claude-code/claude-opus-4", 5.0)] {
            sqlx::query(
                "INSERT INTO request_logs (id, user_id, provider, model, account_id, status_code, latency_ms, cost, created_at)
                 VALUES ($1, 'member', 'claude-code', $2, 'acct_1', 200, 1, $3, $4)",
            )
            .bind(id)
            .bind(model)
            .bind(cost)
            .bind(iso_from_ms(now))
            .execute(db)
            .await
            .expect("log");
        }
        assert!(matches!(attempt(&state, &team, "member", "acct_1", "claude-sonnet-4", true).await, ReserveOutcome::Skip));
        // Another model on the same account, and the same model elsewhere, are free.
        assert!(is_lease(&attempt(&state, &team, "member", "acct_1", "claude-opus-4", true).await));
        assert!(is_lease(&attempt(&state, &team, "member", "acct_2", "claude-sonnet-4", true).await));
    }

    #[tokio::test]
    async fn settles_a_lease_exactly_once_either_way() {
        let Some((state, team)) = fixture().await else { return skip_without_db() };
        let now = now_ms();
        replace_limits(state.pool(), &team.id, "owner", "member", &[input("pool:owner", LimitKind::Requests, LimitInterval::Daily, 2.0)], now)
            .await
            .expect("set limits");
        let released = attempt(&state, &team, "member", "acct_1", "claude-sonnet-4", true).await;
        let ReserveOutcome::Admitted(lease) = released else { panic!("expected a lease") };
        lease.settle(LeaseOutcome::Released).await.expect("settle");
        lease.settle(LeaseOutcome::Consumed).await.expect("idempotent");
        assert_eq!(ledger(&state, "released").await, 1);
        assert_eq!(ledger(&state, "consumed").await, 0);

        let consumed = attempt(&state, &team, "member", "acct_1", "claude-sonnet-4", true).await;
        let ReserveOutcome::Admitted(lease) = consumed else { panic!("expected a lease") };
        lease.settle(LeaseOutcome::Consumed).await.expect("settle");
        lease.settle(LeaseOutcome::Consumed).await.expect("idempotent");
        assert_eq!(ledger(&state, "consumed").await, 1);
        // A released attempt freed its unit, so the ceiling of two still has room.
        assert!(is_lease(&attempt(&state, &team, "member", "acct_1", "claude-sonnet-4", true).await));
    }

    /// The team owner is a borrower like anyone else on a member's share: nothing until the
    /// share's sharer gives them a row or makes it Public, and a Public share is still bounded by
    /// whatever rows match.
    #[tokio::test]
    async fn the_team_owner_borrows_a_members_share_only_once_granted_or_public() {
        use crate::teams::store::set_access;
        let Some((state, team)) = fixture().await else { return skip_without_db() };
        let now = now_ms();
        member_shares(&state, &team).await;
        assert!(shared_ids(&state, "owner", ProviderId::ClaudeCode).await.is_empty());
        assert!(matches!(attempt(&state, &team, "owner", "acct_member", "claude-sonnet-4", true).await, ReserveOutcome::Skip));
        // The owner cannot grant themselves a row in the member's pool.
        assert!(replace_limits(state.pool(), &team.id, "owner", "owner", &[input("account:acct_member", LimitKind::Unlimited, LimitInterval::Total, 0.0)], now)
            .await
            .is_err());

        // Public: every teammate may use it with no row.
        assert!(set_access(state.pool(), &team.id, "acct_member", true).await.expect("access"));
        assert_eq!(shared_ids(&state, "owner", ProviderId::ClaudeCode).await, ["acct_member"]);
        let outcome = attempt(&state, &team, "owner", "acct_member", "claude-sonnet-4", true).await;
        assert!(is_lease(&outcome));
        settle_outcome(outcome, LeaseOutcome::Consumed).await;
        // A row the sharer gives still bounds a Public share.
        replace_limits(state.pool(), &team.id, "member", "owner", &[input("pool:member", LimitKind::Requests, LimitInterval::Daily, 0.0)], now)
            .await
            .expect("member's row for the owner");
        assert!(matches!(attempt(&state, &team, "owner", "acct_member", "claude-sonnet-4", true).await, ReserveOutcome::Skip));

        // Restricted again: only a row the sharer gives opens it.
        assert!(set_access(state.pool(), &team.id, "acct_member", false).await.expect("access"));
        replace_limits(state.pool(), &team.id, "member", "owner", &[], now).await.expect("clear");
        assert!(shared_ids(&state, "owner", ProviderId::ClaudeCode).await.is_empty());
        replace_limits(state.pool(), &team.id, "member", "owner", &[input("account:acct_member", LimitKind::Unlimited, LimitInterval::Total, 0.0)], now)
            .await
            .expect("grant");
        assert_eq!(shared_ids(&state, "owner", ProviderId::ClaudeCode).await, ["acct_member"]);
        assert!(is_lease(&attempt(&state, &team, "owner", "acct_member", "claude-sonnet-4", true).await));
        // A row in one pool opens nothing in another: the member's grant leaves the owner's own
        // accounts alone, and the member's pool row for third does not reach the owner's shares.
        sqlx::query("DELETE FROM cloud_team_limits WHERE id = 'l_third_owner'").execute(state.pool()).await.expect("clear");
        assert_eq!(shared_ids(&state, "third", ProviderId::ClaudeCode).await, ["acct_member"]);
        assert!(matches!(attempt(&state, &team, "third", "acct_1", "claude-sonnet-4", true).await, ReserveOutcome::Skip));
    }

    #[tokio::test]
    async fn re_reads_membership_and_shares_on_every_attempt() {
        let Some((state, team)) = fixture().await else { return skip_without_db() };
        let db = state.pool().clone();
        // One extension instance for the whole request, as the core composes it.
        let extension = TeamPoolExtension::new();
        let first = candidate(&state, &team, "acct_1", "claude-sonnet-4", true).await;
        let ctx = |user: &'static str| ReserveContext { user_id: user, upstream_model: "claude-sonnet-4" };
        assert!(is_lease(&extension.reserve_attempt(&state, ctx("member"), &first).await.expect("reserve")));
        sqlx::query("DELETE FROM cloud_team_shares WHERE account_id = 'acct_1'").execute(&db).await.expect("unshare");
        assert!(matches!(extension.reserve_attempt(&state, ctx("member"), &first).await.expect("reserve"), ReserveOutcome::Skip));
        // The same goes for a membership dropped mid-walk.
        let second = candidate(&state, &team, "acct_2", "claude-sonnet-4", true).await;
        sqlx::query("DELETE FROM cloud_team_members WHERE user_id = 'member'").execute(&db).await.expect("remove");
        assert!(matches!(extension.reserve_attempt(&state, ctx("member"), &second).await.expect("reserve"), ReserveOutcome::Skip));
        // A candidate the caller owns is still theirs to use.
        let own = candidate(&state, &team, "acct_member", "claude-sonnet-4", false).await;
        assert!(matches!(extension.reserve_attempt(&state, ctx("member"), &own).await.expect("reserve"), ReserveOutcome::Ungoverned));
    }

    /// `third` joins the fixture team with a row in each pool (`l_third` in the member's,
    /// `l_third_owner` in the owner's), and the member shares `acct_member`.
    async fn member_shares(state: &AppState, team: &TeamRow) {
        let db = state.pool();
        seed_named_user(db, "third", "third@example.test", Some("Third")).await;
        sqlx::query("INSERT INTO cloud_team_members (team_id, user_id, role, joined_at) VALUES ($1, 'third', 'member', 0)")
            .bind(&team.id)
            .execute(db)
            .await
            .expect("join");
        sqlx::query(
            "INSERT INTO cloud_team_limits (id, team_id, member_user_id, scope, kind, \"interval\", ceiling)
             VALUES ('l_third', $1, 'third', 'pool:member', 'requests', 'monthly', 1000000),
                    ('l_third_owner', $1, 'third', 'pool:owner', 'requests', 'monthly', 1000000)",
        )
        .bind(&team.id)
        .execute(db)
        .await
        .expect("third's grant");
        sqlx::query("INSERT INTO cloud_team_shares (team_id, account_id, created_at) VALUES ($1, 'acct_member', $2)")
            .bind(&team.id)
            // The newest share of the fixture.
            .bind(now_ms() + 1000)
            .execute(db)
            .await
            .expect("member share");
    }

    async fn cap(state: &AppState, team: &TeamRow, kind: LimitKind, ceiling: f64) {
        let cap = input("share:acct_member", kind, LimitInterval::Daily, ceiling);
        crate::teams::store::set_caps(state.pool(), &team.id, "member", "acct_member", &[cap], now_ms(), &[]).await.expect("cap");
    }

    async fn log(state: &AppState, id: &str, user: &str, account: &str, cost: f64) {
        sqlx::query(
            "INSERT INTO request_logs (id, user_id, provider, model, account_id, status_code, latency_ms, cost, created_at)
             VALUES ($1, $2, 'claude-code', 'claude-code/claude-sonnet-4', $3, 200, 1, $4, $5)",
        )
        .bind(id)
        .bind(user)
        .bind(account)
        .bind(cost)
        .bind(iso_from_ms(now_ms()))
        .execute(state.pool())
        .await
        .expect("log");
    }

    /// A row in the member's pool for `user`, far out of reach.
    async fn grant(state: &AppState, team: &TeamRow, user: &str) {
        sqlx::query(
            "INSERT INTO cloud_team_limits (id, team_id, member_user_id, scope, kind, \"interval\", ceiling)
             VALUES ($1, $2, $3, 'pool:member', 'requests', 'monthly', 1000000)",
        )
        .bind(format!("l_grant_{user}"))
        .bind(&team.id)
        .bind(user)
        .execute(state.pool())
        .await
        .expect("grant");
    }

    #[tokio::test]
    async fn lends_a_members_restricted_share_to_covered_teammates_only() {
        let Some((state, team)) = fixture().await else { return skip_without_db() };
        member_shares(&state, &team).await;
        let shared = TeamPoolExtension::new()
            .list_shared(&state, "third", ProviderId::ClaudeCode, ListSharedOptions::default())
            .await
            .expect("list");
        // The row keeps its sharer's id and names the sharer, not the team owner.
        let row = shared.iter().find(|row| row.account.id == "acct_member").expect("member's share");
        assert_eq!((row.account.user_id.as_str(), row.share.owner_label.as_str()), ("member", "member@example.test"));
        assert_eq!(shared_ids(&state, "third", ProviderId::ClaudeCode).await, ["acct_member", "acct_2", "acct_1"]);
        // The sharer never borrows their own row, and the team owner has no implicit access.
        assert_eq!(shared_ids(&state, "member", ProviderId::ClaudeCode).await, ["acct_2", "acct_1"]);
        assert!(shared_ids(&state, "owner", ProviderId::ClaudeCode).await.is_empty());
        assert!(matches!(attempt(&state, &team, "owner", "acct_member", "claude-sonnet-4", true).await, ReserveOutcome::Skip));
        // Without their row in the member's pool, third keeps the owner's shares and loses this one.
        sqlx::query("DELETE FROM cloud_team_limits WHERE id = 'l_third'").execute(state.pool()).await.expect("clear");
        assert_eq!(shared_ids(&state, "third", ProviderId::ClaudeCode).await, ["acct_2", "acct_1"]);
        assert!(matches!(attempt(&state, &team, "third", "acct_member", "claude-sonnet-4", true).await, ReserveOutcome::Skip));
        // The share leaves with its sharer.
        grant(&state, &team, "third").await;
        assert!(is_lease(&attempt(&state, &team, "third", "acct_member", "claude-sonnet-4", true).await));
        sqlx::query("DELETE FROM cloud_team_members WHERE user_id = 'member'").execute(state.pool()).await.expect("leave");
        assert_eq!(shared_ids(&state, "third", ProviderId::ClaudeCode).await, ["acct_2", "acct_1"]);
        assert!(matches!(attempt(&state, &team, "third", "acct_member", "claude-sonnet-4", true).await, ReserveOutcome::Skip));
    }

    #[tokio::test]
    async fn an_off_share_is_lent_to_nobody_and_keeps_everything_that_names_it() {
        use crate::teams::store::set_sharing;
        let Some((state, team)) = fixture().await else { return skip_without_db() };
        let db = state.pool().clone();
        member_shares(&state, &team).await;
        cap(&state, &team, LimitKind::Requests, 5.0).await;
        let ext = TeamPoolExtension::new();
        assert!(ext.set_shared_priority(&state, "third", "acct_member", 7).await.expect("order"));
        let member_account = ["acct_member".to_string()];
        let own_bars = || ext.own_bars(&state, "member", ProviderId::ClaudeCode, &member_account);
        assert_eq!(own_bars().await.expect("bars")["acct_member"].len(), 1, "the sharer sees their cap bar while it is on");

        assert!(set_sharing(&db, &team.id, "acct_member", false, now_ms()).await.expect("off"));
        // Nobody borrows it: not the covered teammate.
        assert_eq!(shared_ids(&state, "third", ProviderId::ClaudeCode).await, ["acct_2", "acct_1"]);
        assert_eq!(shared_ids(&state, "owner", ProviderId::ClaudeCode).await, Vec::<String>::new());
        // A candidate list built before it went off is refused at the attempt.
        assert!(matches!(attempt(&state, &team, "third", "acct_member", "claude-sonnet-4", true).await, ReserveOutcome::Skip));
        assert!(matches!(attempt(&state, &team, "owner", "acct_member", "claude-sonnet-4", true).await, ReserveOutcome::Skip));
        assert!(!ext.set_shared_priority(&state, "third", "acct_member", 9).await.expect("order"));
        // Its sharer has it to themselves, with no team bars on it.
        assert!(matches!(attempt(&state, &team, "member", "acct_member", "claude-sonnet-4", false).await, ReserveOutcome::Ungoverned));
        assert!(own_bars().await.expect("bars").is_empty());
        // The team owner's own share is ungoverned for them on or off, and carries no bars off.
        assert!(matches!(attempt(&state, &team, "owner", "acct_1", "claude-sonnet-4", false).await, ReserveOutcome::Ungoverned));
        assert!(set_sharing(&db, &team.id, "acct_1", false, now_ms()).await.expect("off"));
        assert!(matches!(attempt(&state, &team, "owner", "acct_1", "claude-sonnet-4", false).await, ReserveOutcome::Ungoverned));
        assert!(ext.own_bars(&state, "owner", ProviderId::ClaudeCode, &["acct_1".to_string()]).await.expect("bars").is_empty());

        // Back on, it is exactly what it was: the cap, the teammate's stored place, the bars.
        assert!(set_sharing(&db, &team.id, "acct_member", true, now_ms()).await.expect("on"));
        let shared = ext.list_shared(&state, "third", ProviderId::ClaudeCode, ListSharedOptions::default()).await.expect("list");
        assert_eq!(shared.iter().map(|row| (row.account.id.as_str(), row.priority)).collect::<Vec<_>>()[0], ("acct_member", 7));
        assert_eq!(own_bars().await.expect("bars")["acct_member"].len(), 1);
        assert!(is_lease(&attempt(&state, &team, "third", "acct_member", "claude-sonnet-4", true).await));
        assert!(!set_sharing(&db, &team.id, "acct_private", false, now_ms()).await.expect("not shared"));
    }

    #[tokio::test]
    async fn never_governs_a_member_with_their_own_rows_on_what_they_share() {
        let Some((state, team)) = fixture().await else { return skip_without_db() };
        member_shares(&state, &team).await;
        member_rows(&state, &team, &[("pool:owner", "usd", "monthly", 1.0), ("account:acct_member", "requests", "daily", 0.0)]).await;
        // Their own share is ungoverned for them, even with a zero row naming it.
        assert!(matches!(attempt(&state, &team, "member", "acct_member", "claude-sonnet-4", false).await, ReserveOutcome::Ungoverned));
        // Its spend never counts toward their USD rows.
        log(&state, "own_spend", "member", "acct_member", 50.0).await;
        assert!(is_lease(&attempt(&state, &team, "member", "acct_1", "claude-sonnet-4", true).await));
        log(&state, "borrowed", "member", "acct_1", 1.0).await;
        assert!(matches!(attempt(&state, &team, "member", "acct_2", "claude-sonnet-4", true).await, ReserveOutcome::Skip));
    }

    #[tokio::test]
    async fn holds_a_requests_cap_across_concurrent_borrowers_and_never_on_its_sharer() {
        let Some((state, team)) = fixture().await else { return skip_without_db() };
        member_shares(&state, &team).await;
        grant(&state, &team, "owner").await;
        cap(&state, &team, LimitKind::Requests, 3.0).await;
        let mut set = tokio::task::JoinSet::new();
        for index in 0..12 {
            let state = state.clone();
            let team = team.clone();
            set.spawn(async move {
                let user = if index % 2 == 0 { "owner" } else { "third" };
                let outcome = attempt(&state, &team, user, "acct_member", "claude-sonnet-4", true).await;
                let admitted = is_lease(&outcome);
                if admitted {
                    settle_outcome(outcome, LeaseOutcome::Consumed).await;
                }
                admitted
            });
        }
        let mut admitted = 0;
        while let Some(result) = set.join_next().await {
            admitted += usize::from(result.expect("task"));
        }
        assert_eq!(admitted, 3);
        // The cap is full for the team owner too, and never for the sharer.
        assert!(matches!(attempt(&state, &team, "owner", "acct_member", "claude-sonnet-4", true).await, ReserveOutcome::Skip));
        assert!(matches!(attempt(&state, &team, "member", "acct_member", "claude-sonnet-4", false).await, ReserveOutcome::Ungoverned));
        // One pooled ledger: third's pool row counted only third's own admissions.
        let cap_units: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM cloud_team_requests r JOIN cloud_team_limits l ON l.id = r.limit_id WHERE l.scope = 'share:acct_member' AND r.state = 'consumed'")
            .fetch_one(state.pool())
            .await
            .expect("count");
        assert_eq!(cap_units, 3);
    }

    #[tokio::test]
    async fn sums_a_usd_cap_over_every_borrower_but_the_sharer() {
        let Some((state, team)) = fixture().await else { return skip_without_db() };
        member_shares(&state, &team).await;
        grant(&state, &team, "owner").await;
        cap(&state, &team, LimitKind::Usd, 1.0).await;
        log(&state, "sharer", "member", "acct_member", 50.0).await;
        log(&state, "owner_use", "owner", "acct_member", 0.4).await;
        log(&state, "third_use", "third", "acct_member", 0.4).await;
        // The owner's spend counts toward the cap, the sharer's own never does.
        let own = TeamPoolExtension::new().own_bars(&state, "member", ProviderId::ClaudeCode, &["acct_member".to_string()]).await.expect("bars");
        assert_eq!(own["acct_member"].iter().map(|w| w.value.clone().unwrap_or_default()).collect::<Vec<_>>(), ["$0.8 / $1"]);
        assert!(is_lease(&attempt(&state, &team, "third", "acct_member", "claude-sonnet-4", true).await));
        log(&state, "third_more", "third", "acct_member", 0.2).await;
        assert!(matches!(attempt(&state, &team, "owner", "acct_member", "claude-sonnet-4", true).await, ReserveOutcome::Skip));
        assert!(matches!(attempt(&state, &team, "third", "acct_member", "claude-sonnet-4", true).await, ReserveOutcome::Skip));
        // A cap grants nothing: with room under it again, a teammate with no covering row is
        // still skipped.
        sqlx::query("DELETE FROM request_logs WHERE user_id <> 'member'").execute(state.pool()).await.expect("clear");
        assert!(is_lease(&attempt(&state, &team, "third", "acct_member", "claude-sonnet-4", true).await));
        sqlx::query("DELETE FROM cloud_team_limits WHERE id = 'l_third'").execute(state.pool()).await.expect("clear");
        assert!(matches!(attempt(&state, &team, "third", "acct_member", "claude-sonnet-4", true).await, ReserveOutcome::Skip));
    }

    #[tokio::test]
    async fn shows_cap_bars_to_borrowers_after_their_allowance_and_to_the_sharer_on_their_own_row() {
        let Some((state, team)) = fixture().await else { return skip_without_db() };
        member_shares(&state, &team).await;
        cap(&state, &team, LimitKind::Usd, 2.0).await;
        log(&state, "third_use", "third", "acct_member", 0.5).await;
        let borrowed = TeamPoolExtension::new()
            .list_shared(&state, "third", ProviderId::ClaudeCode, ListSharedOptions { usage: true })
            .await
            .expect("list");
        let row = borrowed.iter().find(|row| row.account.id == "acct_member").expect("row");
        let bars: Vec<(String, String)> =
            row.usage.clone().expect("usage").windows.into_iter().map(|w| (w.label, w.value.unwrap_or_default())).collect();
        assert_eq!(bars, [("Request".to_string(), "0 / 1M".to_string()), ("Cap".to_string(), "$0.5 / $2".to_string())]);
        // The sharer sees how much of the cap the team used, and no allowance of their own.
        let own = TeamPoolExtension::new().own_bars(&state, "member", ProviderId::ClaudeCode, &["acct_member".to_string()]).await.expect("bars");
        assert_eq!(own["acct_member"].iter().map(|w| (w.label.clone(), w.value.clone().unwrap_or_default())).collect::<Vec<_>>(), [("Cap".to_string(), "$0.5 / $2".to_string())]);
    }

    #[tokio::test]
    async fn offers_a_shared_endpoint_once_per_slug_to_covered_teammates_only() {
        let Some((state, team)) = fixture().await else { return skip_without_db() };
        let db = state.pool().clone();
        member_shares(&state, &team).await;
        crate::test_support::seed_endpoint(&db, "acct_gw", "owner", "gw", "Gateway").await;
        crate::test_support::seed_endpoint(&db, "acct_later", "member", "later", "Later").await;
        for (account, at) in [("acct_gw", 1_i64), ("acct_later", 2)] {
            sqlx::query("INSERT INTO cloud_team_shares (team_id, account_id, created_at) VALUES ($1, $2, $3)")
                .bind(&team.id)
                .bind(account)
                .bind(at)
                .execute(&db)
                .await
                .expect("share");
        }
        let custom = |viewer: &'static str| {
            let state = state.clone();
            async move {
                TeamPoolExtension::new()
                    .list_shared_custom(&state, viewer, ListSharedOptions::default())
                    .await
                    .expect("list")
                    .into_iter()
                    .map(|row| (row.provider.slug, row.account.id, row.account.user_id, row.share.owner_label))
                    .collect::<Vec<_>>()
            }
        };
        assert_eq!(
            custom("third").await,
            [
                ("later".to_string(), "acct_later".to_string(), "member".to_string(), "member@example.test".to_string()),
                ("gw".to_string(), "acct_gw".to_string(), "owner".to_string(), "Owner Person".to_string()),
            ]
        );
        // Never the viewer's own endpoint, never to a stranger.
        assert_eq!(custom("member").await.into_iter().map(|row| row.0).collect::<Vec<_>>(), ["gw"]);
        assert!(custom("outsider").await.is_empty());
        // A rename onto the held slug ties the two shares: neither is listed, and the tie
        // never routes a teammate's traffic for `gw` to the renamed endpoint.
        let rename = |slug: &'static str| {
            let db = db.clone();
            async move {
                sqlx::query("UPDATE upstream_accounts SET provider = $1 WHERE id = 'acct_later'").bind(slug).execute(&db).await.expect("rename");
                sqlx::query("UPDATE custom_providers SET slug = $1 WHERE id = 'cp_acct_later'").bind(slug).execute(&db).await.expect("rename");
            }
        };
        rename("gw").await;
        assert!(custom("third").await.is_empty());
        assert!(matches!(attempt(&state, &team, "third", "acct_gw", "gpt-4o", true).await, ReserveOutcome::Skip));
        assert!(matches!(attempt(&state, &team, "third", "acct_later", "gpt-4o", true).await, ReserveOutcome::Skip));
        // Renaming away or withdrawing either share restores the other.
        rename("later").await;
        assert_eq!(custom("third").await.into_iter().map(|row| row.1).collect::<Vec<_>>(), ["acct_later", "acct_gw"]);
        rename("gw").await;
        assert!(crate::teams::store::withdraw_share(&db, &team.id, "acct_later").await.expect("withdraw"));
        assert_eq!(custom("third").await.into_iter().map(|row| row.1).collect::<Vec<_>>(), ["acct_gw"]);
        // No covering row, no endpoint; an endpoint is reached through account rows too.
        member_rows(&state, &team, &[("account:acct_gw", "requests", "daily", 5.0)]).await;
        assert_eq!(custom("member").await.into_iter().map(|row| row.1).collect::<Vec<_>>(), ["acct_gw"]);
        sqlx::query("DELETE FROM cloud_team_limits WHERE member_user_id = 'third'").execute(&db).await.expect("clear");
        assert!(custom("third").await.is_empty());
        // Its usage carries the same bars as a shared account.
        let with_usage = TeamPoolExtension::new().list_shared_custom(&state, "member", ListSharedOptions { usage: true }).await.expect("list");
        let windows = with_usage[0].usage.clone().expect("usage").windows;
        assert_eq!(windows.iter().map(|w| w.value.clone().unwrap_or_default()).collect::<Vec<_>>(), ["0 / 5"]);
    }

    /// A shared CLI provider is lent like an endpoint (docs/teams.md § Scope): to covered
    /// teammates only, never to its sharer, through `list_shared_cli` and never
    /// `list_shared_custom`, and the core routes a teammate's `<slug>/<model>` to the sharer's
    /// row, whose tunnel it is. An endpoint renamed onto its slug ties both.
    #[tokio::test]
    async fn lends_a_shared_cli_provider_to_covered_teammates_and_routes_it_to_the_sharers_row() {
        let Some((state, team)) = fixture().await else { return skip_without_db() };
        let db = state.pool().clone();
        member_shares(&state, &team).await;
        crate::test_support::seed_cli_provider(&db, "acct_box", "owner", "box").await;
        // The owner's agent reported one model; a borrower may call only what is exposed.
        sqlx::query("UPDATE cli_providers SET models_json = '[\"qwen3\"]' WHERE id = 'cli_acct_box'").execute(&db).await.expect("report");
        crate::test_support::seed_endpoint(&db, "acct_gw", "member", "gw", "Gateway").await;
        for account in ["acct_box", "acct_gw"] {
            sqlx::query("INSERT INTO cloud_team_shares (team_id, account_id, created_at) VALUES ($1, $2, 1)")
                .bind(&team.id)
                .bind(account)
                .execute(&db)
                .await
                .expect("share");
        }
        let cli = |viewer: &'static str| {
            let state = state.clone();
            async move {
                TeamPoolExtension::new()
                    .list_shared_cli(&state, viewer, ListSharedOptions::default())
                    .await
                    .expect("list")
                    .into_iter()
                    .map(|row| (row.provider.slug, row.provider.id, row.account.id, row.account.user_id))
                    .collect::<Vec<_>>()
            }
        };
        let box_row = vec![("box".to_string(), "cli_acct_box".to_string(), "acct_box".to_string(), "owner".to_string())];
        assert_eq!(cli("third").await, box_row);
        assert!(cli("owner").await.is_empty(), "never the sharer's own");
        assert!(cli("outsider").await.is_empty());
        let endpoints = TeamPoolExtension::new().list_shared_custom(&state, "third", ListSharedOptions::default()).await.expect("list");
        assert_eq!(endpoints.into_iter().map(|row| row.provider.slug).collect::<Vec<_>>(), ["gw"], "a CLI share is no endpoint");

        let routing = crate::test_support::team_pool_state(db.clone());
        let resolved = kano_proxy_core::routing::candidates::resolve_candidates(&routing, "third", "box/qwen3").await.expect("resolve").expect("routes");
        assert!(
            kano_proxy_core::routing::candidates::resolve_candidates(&routing, "third", "box/llama3").await.expect("resolve").is_none(),
            "a model the sharer does not expose is not lent"
        );
        let candidates: Vec<(String, String, bool)> =
            resolved.candidates.iter().map(|c| (c.account.id.clone(), c.account.user_id.clone(), c.share.is_some())).collect();
        assert_eq!(candidates, [("acct_box".to_string(), "owner".to_string(), true)]);
        let box_candidate = resolved.candidates[0].clone();
        let reserve = || async {
            TeamPoolExtension::new()
                .reserve_attempt(&state, ReserveContext { user_id: "third", upstream_model: "qwen3" }, &box_candidate)
                .await
                .expect("reserve")
        };
        assert!(matches!(reserve().await, ReserveOutcome::Admitted(_)));

        // The member's endpoint renamed onto the CLI slug: neither is lent, neither admits.
        for (table, column, id) in [("upstream_accounts", "provider", "acct_gw"), ("custom_providers", "slug", "cp_acct_gw")] {
            sqlx::query(&format!("UPDATE {table} SET {column} = 'box' WHERE id = $1")).bind(id).execute(&db).await.expect("rename");
        }
        assert!(cli("third").await.is_empty());
        assert!(matches!(reserve().await, ReserveOutcome::Skip));
    }

    /// The seam end to end: the core's own resolver, with this extension composed in, takes a
    /// teammate's `<slug>/<model>` to the sharer's row and nobody else's anywhere.
    #[tokio::test]
    async fn the_core_routes_a_shared_slug_to_its_sharers_row_for_covered_teammates_only() {
        let Some((state, team)) = fixture().await else { return skip_without_db() };
        let db = state.pool().clone();
        member_shares(&state, &team).await;
        crate::test_support::seed_endpoint(&db, "acct_gw", "owner", "gw", "Gateway").await;
        crate::test_support::seed_endpoint(&db, "acct_later", "third", "later", "Later").await;
        for account in ["acct_gw", "acct_later"] {
            sqlx::query("INSERT INTO cloud_team_shares (team_id, account_id, created_at) VALUES ($1, $2, 1)")
                .bind(&team.id)
                .bind(account)
                .execute(&db)
                .await
                .expect("share");
        }
        let state = crate::test_support::team_pool_state(db.clone());
        // (account, its owner, borrowed) of every candidate the core would try.
        let routed = |user: &'static str, model: &'static str| {
            let state = state.clone();
            async move {
                kano_proxy_core::routing::candidates::resolve_candidates(&state, user, model)
                    .await
                    .expect("resolve")
                    .map(|r| r.candidates.into_iter().map(|c| (c.account.id, c.account.user_id, c.share.is_some())).collect::<Vec<_>>())
            }
        };
        let gw = |borrowed: bool| Some(vec![("acct_gw".to_string(), "owner".to_string(), borrowed)]);
        assert_eq!(routed("member", "gw/gpt-4o").await, gw(true));
        // The sharer reaches the same row as their own, and a stranger reaches nothing.
        assert_eq!(routed("owner", "gw/gpt-4o").await, gw(false));
        assert_eq!(routed("outsider", "gw/gpt-4o").await, None);
        // Two shares on one slug: a teammate's request goes to neither, each sharer keeps theirs.
        for (table, column, id) in [("upstream_accounts", "provider", "acct_later"), ("custom_providers", "slug", "cp_acct_later")] {
            sqlx::query(&format!("UPDATE {table} SET {column} = 'gw' WHERE id = $1")).bind(id).execute(&db).await.expect("rename");
        }
        assert_eq!(routed("member", "gw/gpt-4o").await, None);
        assert_eq!(routed("owner", "gw/gpt-4o").await, gw(false));
        assert_eq!(routed("third", "gw/gpt-4o").await, Some(vec![("acct_later".to_string(), "third".to_string(), false)]));
    }
}
