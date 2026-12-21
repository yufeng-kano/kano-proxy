//! Team limit rows (docs/teams.md § Limits).
//!
//! Limits are cumulative: an attempt must pass every row whose scope matches the candidate
//! account and model. `usd` rows are a pre-attempt check over `request_logs.cost`; `requests`
//! rows are an atomic reservation ledger. Every row belongs to one sharer's pool, the sharer its
//! scope names, and only matches that pool's accounts. On a Restricted share a row is also the
//! grant — a member with no row covering it cannot see or attempt it at all; a Public share
//! needs none (docs/teams.md § Limits "Access").

use std::collections::{HashMap, HashSet};

use kano_proxy_core::ids::new_id;
use serde_json::Value;
use sqlx::{PgPool, Row};

use super::windows::{limit_window, Window, WindowSpec};
use kano_proxy_core::db::accounts::iso_from_ms;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum LimitKind {
    Requests,
    Usd,
    /// A grant with no ceiling: it covers its scope like any row, never rejects an attempt,
    /// reserves nothing, and lets the member see the covered accounts' upstream usage windows.
    Unlimited,
}

impl LimitKind {
    pub fn as_str(self) -> &'static str {
        match self {
            LimitKind::Requests => "requests",
            LimitKind::Usd => "usd",
            LimitKind::Unlimited => "unlimited",
        }
    }
    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "requests" => Some(LimitKind::Requests),
            "usd" => Some(LimitKind::Usd),
            "unlimited" => Some(LimitKind::Unlimited),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum LimitInterval {
    Daily,
    Weekly,
    Monthly,
    Total,
}

impl LimitInterval {
    pub fn as_str(self) -> &'static str {
        match self {
            LimitInterval::Daily => "daily",
            LimitInterval::Weekly => "weekly",
            LimitInterval::Monthly => "monthly",
            LimitInterval::Total => "total",
        }
    }
    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "daily" => Some(LimitInterval::Daily),
            "weekly" => Some(LimitInterval::Weekly),
            "monthly" => Some(LimitInterval::Monthly),
            "total" => Some(LimitInterval::Total),
            _ => None,
        }
    }
}

/// One `cloud_team_limits` row.
#[derive(Debug, Clone, PartialEq)]
pub struct LimitRow {
    pub id: String,
    pub member_user_id: String,
    pub scope: String,
    pub kind: LimitKind,
    pub interval: LimitInterval,
    pub ceiling: f64,
    pub reset_anchor: Option<i64>,
    pub utc_offset_minutes: i32,
    pub period_start: Option<i64>,
    pub reset_at: Option<i64>,
    pub reset_generation: i32,
    pub revision: i32,
}

impl LimitRow {
    pub fn from_row(row: &sqlx::postgres::PgRow) -> Result<Self, sqlx::Error> {
        let kind: String = row.try_get("kind")?;
        let interval: String = row.try_get("interval")?;
        Ok(Self {
            id: row.try_get("id")?,
            member_user_id: row.try_get("member_user_id")?,
            scope: row.try_get("scope")?,
            kind: LimitKind::parse(&kind).unwrap_or(LimitKind::Requests),
            interval: LimitInterval::parse(&interval).unwrap_or(LimitInterval::Total),
            ceiling: row.try_get("ceiling")?,
            reset_anchor: row.try_get("reset_anchor")?,
            utc_offset_minutes: row.try_get("utc_offset_minutes")?,
            period_start: row.try_get("period_start")?,
            reset_at: row.try_get("reset_at")?,
            reset_generation: row.try_get("reset_generation")?,
            revision: row.try_get("revision")?,
        })
    }

    pub fn spec(&self) -> WindowSpec {
        WindowSpec {
            interval: self.interval,
            reset_anchor: self.reset_anchor,
            utc_offset_minutes: self.utc_offset_minutes,
            period_start: self.period_start,
            reset_at: self.reset_at,
        }
    }

    pub fn window(&self, now: i64) -> Window {
        limit_window(self.spec(), now)
    }
}

pub const SELECT_LIMIT_COLUMNS: &str =
    "id, member_user_id, scope, kind, \"interval\", ceiling, reset_anchor, utc_offset_minutes, period_start, reset_at, reset_generation, revision";

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LimitScope {
    /// Every share of one sharer's pool, present and future.
    Pool(String),
    /// That pool's shares of one builtin provider.
    PoolProvider { sharer_user_id: String, provider: String },
    Account(String),
    Model { account_id: String, upstream_model: String },
    /// A sharer's cap on their own share (docs/teams.md § Share caps): pooled over every
    /// borrower, never a member limit.
    Share(String),
}

impl LimitScope {
    pub fn account_id(&self) -> Option<&str> {
        match self {
            LimitScope::Account(id) | LimitScope::Share(id) => Some(id),
            LimitScope::Model { account_id, .. } => Some(account_id),
            _ => None,
        }
    }

    /// The sharer a `pool:` scope names; `account:`/`model:`/`share:` name theirs through the account.
    pub fn pool_sharer(&self) -> Option<&str> {
        match self {
            LimitScope::Pool(sharer) | LimitScope::PoolProvider { sharer_user_id: sharer, .. } => Some(sharer),
            _ => None,
        }
    }
}

pub fn pool_scope(sharer_user_id: &str) -> String {
    format!("pool:{sharer_user_id}")
}

/// The sharer whose pool a scope belongs to: the one a `pool:` scope names, or the sharer of
/// the account an `account:`/`model:`/`share:` scope names, looked up among `shares`. `None`
/// for an unparseable scope or an account the team does not share.
pub fn scope_pool<'a>(scope: &'a LimitScope, shares: &'a [ShareRef]) -> Option<&'a str> {
    scope.pool_sharer().or_else(|| {
        let account = scope.account_id()?;
        shares.iter().find(|share| share.account_id == account).map(|share| share.sharer_user_id.as_str())
    })
}

pub const SHARE_SCOPE_PREFIX: &str = "share:";

pub fn share_scope(account_id: &str) -> String {
    format!("{SHARE_SCOPE_PREFIX}{account_id}")
}

/// `pool:<sharerUserId>` | `pool:<sharerUserId>/<provider>` | `account:<id>` |
/// `model:<accountId>/<upstreamModel>` | `share:<accountId>`. Core user and account ids are
/// `[A-Za-z0-9_]`, so the first slash separates the id from a provider, or from a model name
/// that may itself contain slashes. The pre-pool `team` and `provider:` scopes parse to nothing:
/// `cloud_0006` rewrote every stored one.
pub fn parse_scope(scope: &str) -> Option<LimitScope> {
    let (prefix, rest) = scope.split_once(':')?;
    match prefix {
        "pool" => match rest.split_once('/') {
            None if !rest.is_empty() => Some(LimitScope::Pool(rest.to_string())),
            Some((sharer, provider)) if !sharer.is_empty() && !provider.is_empty() && !provider.contains('/') => {
                Some(LimitScope::PoolProvider { sharer_user_id: sharer.to_string(), provider: provider.to_string() })
            }
            _ => None,
        },
        "account" if !rest.is_empty() => Some(LimitScope::Account(rest.to_string())),
        "share" if !rest.is_empty() => Some(LimitScope::Share(rest.to_string())),
        "model" => {
            let slash = rest.find('/')?;
            if slash == 0 || slash == rest.len() - 1 {
                return None;
            }
            Some(LimitScope::Model { account_id: rest[..slash].to_string(), upstream_model: rest[slash + 1..].to_string() })
        }
        _ => None,
    }
}

/// One limit row as a request body carries it.
#[derive(Debug, Clone, PartialEq)]
pub struct LimitInput {
    pub id: Option<String>,
    pub revision: Option<i32>,
    /// `None` = absent, `Some(None)` = an explicit `null` that clears the schedule.
    pub reset_at: Option<Option<i64>>,
    pub utc_offset_minutes: Option<i32>,
    pub scope: String,
    pub kind: LimitKind,
    pub interval: LimitInterval,
    pub ceiling: f64,
}

/// Validates one limit row from a request body; `None` rejects the whole edit.
pub fn parse_limit(input: &Value) -> Option<LimitInput> {
    let row = input.as_object()?;
    let scope = row.get("scope")?.as_str()?.to_string();
    parse_scope(&scope)?;
    let kind = LimitKind::parse(row.get("kind")?.as_str()?)?;
    let interval = LimitInterval::parse(row.get("interval")?.as_str()?)?;
    let ceiling = row.get("ceiling")?.as_f64().filter(|v| v.is_finite() && *v >= 0.0)?;
    if kind == LimitKind::Requests && ceiling.fract() != 0.0 {
        return None;
    }
    let id = match row.get("id") {
        None => None,
        Some(Value::String(s)) if !s.is_empty() => Some(s.clone()),
        Some(_) => return None,
    };
    let revision = match row.get("revision") {
        None => None,
        Some(value) => Some(i32::try_from(value.as_i64().filter(|v| *v >= 0)?).ok()?),
    };
    let reset_at = match row.get("resetAt") {
        None => None,
        Some(Value::Null) => Some(None),
        Some(value) => {
            let at = value.as_i64().filter(|v| *v >= 0 && *v <= crate::time_utils::utc_ms(9999, 0, 1, 0, 0, 0, 0))?;
            Some(Some(at))
        }
    };
    let utc_offset_minutes = match row.get("utcOffsetMinutes") {
        None => None,
        Some(value) => Some(i32::try_from(value.as_i64().filter(|v| (-720..=840).contains(v))?).ok()?),
    };
    // A `total` interval has no window, so it can carry no reset time.
    if interval == LimitInterval::Total && matches!(reset_at, Some(Some(_))) {
        return None;
    }
    // An unlimited row counts nothing, so it has one shape: no window and no ceiling.
    if kind == LimitKind::Unlimited && (interval != LimitInterval::Total || ceiling != 0.0) {
        return None;
    }
    Some(LimitInput { id, revision, reset_at, utc_offset_minutes, scope, kind, interval, ceiling })
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AttemptTarget<'a> {
    /// Whose pool the candidate is in.
    pub sharer_user_id: &'a str,
    pub provider: &'a str,
    pub account_id: &'a str,
    pub upstream_model: &'a str,
}

/// Every member row that governs this candidate. A row with an unparseable scope is ignored:
/// the routes cannot produce one, and one corrupt row must not close the pool for a whole
/// team. A cap is never a member's own row, so it matches nothing here.
pub fn matching_limits<'a>(rows: &'a [LimitRow], target: &AttemptTarget<'_>) -> Vec<&'a LimitRow> {
    rows.iter()
        .filter(|row| match parse_scope(&row.scope) {
            Some(LimitScope::Pool(sharer)) => sharer == target.sharer_user_id,
            Some(LimitScope::PoolProvider { sharer_user_id, provider }) => sharer_user_id == target.sharer_user_id && provider == target.provider,
            Some(LimitScope::Account(id)) => id == target.account_id,
            Some(LimitScope::Model { account_id, upstream_model }) => account_id == target.account_id && upstream_model == target.upstream_model,
            Some(LimitScope::Share(_)) | None => false,
        })
        .collect()
}

/// Every member row that covers this account at all — its sharer's whole pool, that pool's
/// provider, the account, or any of its models. On a Restricted share rows are the grant: a
/// member sees and may attempt it only when this is non-empty. A cap grants nothing.
pub fn covering_limits<'a>(rows: &'a [LimitRow], sharer_user_id: &str, provider: &str, account_id: &str) -> Vec<&'a LimitRow> {
    rows.iter().filter(|row| covers(row, sharer_user_id, provider, account_id)).collect()
}

/// Whether this one member row covers the account (see [`covering_limits`]).
pub fn covers(row: &LimitRow, sharer_user_id: &str, provider: &str, account_id: &str) -> bool {
    match parse_scope(&row.scope) {
        Some(LimitScope::Pool(sharer)) => sharer == sharer_user_id,
        Some(LimitScope::PoolProvider { sharer_user_id: sharer, provider: p }) => sharer == sharer_user_id && p == provider,
        Some(LimitScope::Share(_)) | None => false,
        Some(scope) => scope.account_id() == Some(account_id),
    }
}

/// A share as the limit maths sees it: the account and the member who shared it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ShareRef {
    pub account_id: String,
    pub sharer_user_id: String,
}

/// What the limit maths needs to know about a team, read once per caller.
#[derive(Debug, Clone)]
pub struct TeamFacts {
    /// Current members, the owner included.
    pub member_user_ids: Vec<String>,
    /// The team's live shares.
    pub shares: Vec<ShareRef>,
}

/// The shared accounts whose spend counts toward one of `member`'s USD rows: the shares in the
/// row's pool, never the member's own, which no row governs (docs/teams.md § Limits). An
/// `account:`/`model:` row narrows this to its one account in [`usd_spend`].
fn counted_accounts(shares: &[ShareRef], member_user_id: &str, scope: &LimitScope) -> Vec<String> {
    shares
        .iter()
        .filter(|share| share.sharer_user_id != member_user_id)
        .filter(|share| scope.pool_sharer().is_none_or(|sharer| sharer == share.sharer_user_id))
        .map(|share| share.account_id.clone())
        .collect()
}

struct UsdSpendQuery<'a> {
    /// The member whose spend is summed. Unused for a `share:` cap, which sums
    /// `borrower_user_ids` instead.
    member_user_id: &'a str,
    /// For a `share:` cap: the team's current members except the sharer, the owner included.
    /// Naming them, rather than "anyone but the sharer", keeps the `(user_id, created_at)`
    /// index usable and stops counting someone once they have left (docs/teams.md § Share caps).
    borrower_user_ids: &'a [String],
    scope: &'a str,
    window_start: i64,
    /// Accounts currently shared with the member's team that count for this member; nothing
    /// else counts.
    shared_account_ids: &'a [String],
    reset_at: Option<i64>,
}

/// One positional argument of [`usd_spend`]'s statement.
enum Bind<'a> {
    One(String),
    Many(&'a [String]),
}

/// Appends `bind` and answers its placeholder.
fn arg<'a>(binds: &mut Vec<Bind<'a>>, bind: Bind<'a>) -> String {
    binds.push(bind);
    format!("${}", binds.len())
}

/// The condition that keeps a `request_logs` row (aliased `logs`) out of a team read when its
/// sharer sent it while their share was off: that use is private (docs/teams.md § Limits, § HTTP
/// `GET /api/team/usage`). A borrower's row always stays, since one admitted in the instant before
/// the switch committed is the team's. Log times are ISO text and periods epoch ms, so the log's
/// start is read as a timestamp to compare.
pub fn not_sharers_off_use(logs: &str) -> String {
    format!(
        "NOT EXISTS (SELECT 1 FROM cloud_team_share_off_periods op
                     JOIN upstream_accounts oa ON oa.id = op.account_id
                     WHERE op.account_id = {logs}.account_id
                       AND oa.user_id = {logs}.user_id
                       AND COALESCE({logs}.started_at, {logs}.created_at)::timestamptz >= to_timestamp(op.off_at / 1000.0)
                       AND (op.on_at IS NULL OR COALESCE({logs}.started_at, {logs}.created_at)::timestamptz < to_timestamp(op.on_at / 1000.0)))"
    )
}

/// Estimated USD the member spent on shared accounts inside the window, or, for a cap, what
/// everyone but the sharer spent on that account. The sharer's own use while the share was off
/// counts for nobody ([`not_sharers_off_use`]).
async fn usd_spend(db: &PgPool, query: UsdSpendQuery<'_>) -> Result<f64, sqlx::Error> {
    let Some(scope) = parse_scope(query.scope) else { return Ok(0.0) };
    let shared = query.shared_account_ids;
    if shared.is_empty() {
        return Ok(0.0);
    }
    // Keep the core's (user_id, created_at) index usable; a log cannot precede its dispatch.
    // A cap is pooled over the named borrowers.
    let mut conditions: Vec<String> = Vec::new();
    let mut binds: Vec<Bind<'_>> = Vec::new();
    if matches!(scope, LimitScope::Share(_)) {
        if query.borrower_user_ids.is_empty() {
            return Ok(0.0);
        }
        conditions.push(format!("user_id = ANY({})", arg(&mut binds, Bind::Many(query.borrower_user_ids))));
    } else {
        conditions.push(format!("user_id = {}", arg(&mut binds, Bind::One(query.member_user_id.to_string()))));
    }
    let start = arg(&mut binds, Bind::One(iso_from_ms(query.window_start)));
    conditions.push(format!("created_at >= {start}"));
    conditions.push(format!("COALESCE(started_at, created_at) >= {start}"));
    if let Some(reset_at) = query.reset_at {
        conditions.push(format!("COALESCE(started_at, created_at) > {}", arg(&mut binds, Bind::One(iso_from_ms(reset_at)))));
    }
    match &scope {
        LimitScope::Pool(_) | LimitScope::PoolProvider { .. } => {
            if let LimitScope::PoolProvider { provider, .. } = &scope {
                conditions.push(format!("provider = {}", arg(&mut binds, Bind::One(provider.clone()))));
            }
            conditions.push(format!("account_id = ANY({})", arg(&mut binds, Bind::Many(shared))));
        }
        LimitScope::Account(account_id) | LimitScope::Share(account_id) | LimitScope::Model { account_id, .. } => {
            if !shared.contains(account_id) {
                return Ok(0.0);
            }
            let account = arg(&mut binds, Bind::One(account_id.clone()));
            conditions.push(format!("account_id = {account}"));
            if let LimitScope::Model { upstream_model, .. } = &scope {
                // The core logs the canonical `<provider>/<upstreamModel>` id while a scope
                // stores the bare upstream model, so the account's own provider builds the id
                // to compare; a deleted account matches nothing and sums to zero.
                let model = arg(&mut binds, Bind::One(upstream_model.clone()));
                conditions.push(format!("model = (SELECT a.provider FROM upstream_accounts a WHERE a.id = {account}) || '/' || {model}"));
            }
        }
    }
    conditions.push(not_sharers_off_use("request_logs"));
    let sql = format!("SELECT COALESCE(SUM(cost), 0) AS spend FROM request_logs WHERE {}", conditions.join(" AND "));
    let mut statement = sqlx::query_scalar::<_, f64>(&sql);
    for bind in binds {
        statement = match bind {
            Bind::One(value) => statement.bind(value),
            Bind::Many(values) => statement.bind(values),
        };
    }
    statement.fetch_one(db).await
}

/// [`reserve_charges`] against one member's own rows, read back by id; `None` when any id is
/// not one of that member's rows.
#[cfg(test)]
pub async fn reserve(db: &PgPool, limit_ids: &[String], member_user_id: &str, now: i64) -> Result<Option<Vec<String>>, sqlx::Error> {
    let rows = sqlx::query(&format!("SELECT {SELECT_LIMIT_COLUMNS} FROM cloud_team_limits WHERE id = ANY($1) AND member_user_id = $2"))
        .bind(limit_ids)
        .bind(member_user_id)
        .fetch_all(db)
        .await?;
    let rows: Vec<LimitRow> = rows.iter().map(LimitRow::from_row).collect::<Result<_, _>>()?;
    if rows.len() != limit_ids.iter().collect::<HashSet<_>>().len() {
        return Ok(None);
    }
    reserve_charges(db, &rows.iter().collect::<Vec<_>>(), now).await
}

/// Reserve one unit against every charged `requests` row, or nothing. The rows are the ones
/// the caller decided with — the member's own limits, or a cap, whose one ledger (its
/// sharer's) every borrower charges — and are read again by id here, so an edit or reset
/// that landed since that decision is admitted against the edited row.
///
/// Each limit's own `count(reserved + consumed) < ceiling` guard lives in the statement that
/// inserts its row, and the whole set runs in one transaction that first locks the limit rows
/// it is about to charge, so concurrent reservations serialize and no ceiling is ever
/// exceeded. The insert also requires the revision just read, so a row edited, reset or
/// deleted in between admits nothing. A guarded insert that finds no room is not an error:
/// when some limits admitted the attempt and another did not, the rows already inserted are
/// compensated by marking them `released`, which removes them from every count again. Returns
/// the reservation ids, or `None` when any limit was exhausted. Non-`requests` rows never
/// match and read as exhausted, and so does a row that is gone or no longer belongs to the
/// charged row's member.
pub async fn reserve_charges(db: &PgPool, charges: &[&LimitRow], now: i64) -> Result<Option<Vec<String>>, sqlx::Error> {
    if charges.is_empty() {
        return Ok(Some(Vec::new()));
    }
    let limit_ids: Vec<&str> = charges.iter().map(|charge| charge.id.as_str()).collect();
    let rows = sqlx::query(&format!("SELECT {SELECT_LIMIT_COLUMNS} FROM cloud_team_limits WHERE id = ANY($1)"))
        .bind(&limit_ids)
        .fetch_all(db)
        .await?;
    let rows: Vec<LimitRow> = rows.iter().map(LimitRow::from_row).collect::<Result<_, _>>()?;
    let unique: HashSet<&str> = limit_ids.iter().copied().collect();
    let by_id: HashMap<&str, &LimitRow> = rows.iter().map(|row| (row.id.as_str(), row)).collect();
    if rows.len() != unique.len()
        || rows.iter().any(|row| row.window(now).start > now)
        || charges.iter().any(|charge| by_id.get(charge.id.as_str()).is_none_or(|row| row.member_user_id != charge.member_user_id))
    {
        return Ok(None);
    }

    let mut tx = db.begin().await?;
    // Deterministic lock order, so two attempts charging the same limits cannot deadlock.
    let mut locks: Vec<&str> = unique.into_iter().collect();
    locks.sort();
    for id in locks {
        sqlx::query("SELECT pg_advisory_xact_lock(hashtextextended($1, 0))").bind(id).execute(&mut *tx).await?;
    }
    let mut inserted: Vec<String> = Vec::new();
    let mut ids: Vec<String> = Vec::with_capacity(charges.len());
    for charge in charges {
        let row = by_id.get(charge.id.as_str()).expect("every id was read back");
        let start = row.window(now).start;
        let id = new_id("");
        let affected = sqlx::query(
            r#"
            INSERT INTO cloud_team_requests (id, limit_id, member_user_id, window_start, state, created_at, reset_generation)
            SELECT $1, l.id, l.member_user_id, $2, 'reserved', $3, l.reset_generation
            FROM cloud_team_limits l
            WHERE l.id = $4 AND l.member_user_id = $5 AND l.kind = 'requests' AND l.revision = $6
              AND (SELECT COUNT(*) FROM cloud_team_requests r WHERE r.limit_id = l.id
                   AND r.reset_generation = l.reset_generation AND r.created_at >= $7 AND r.state <> 'released') < l.ceiling
            "#,
        )
        .bind(&id)
        .bind(start)
        .bind(now)
        .bind(&row.id)
        .bind(&row.member_user_id)
        .bind(row.revision)
        .bind(start)
        .execute(&mut *tx)
        .await?
        .rows_affected();
        if affected == 1 {
            inserted.push(id.clone());
        }
        ids.push(id);
    }
    if inserted.len() == ids.len() {
        tx.commit().await?;
        return Ok(Some(ids));
    }
    if !inserted.is_empty() {
        settle(&mut *tx, &inserted, "released", now).await?;
    }
    tx.commit().await?;
    Ok(None)
}

/// Idempotent: a reservation already consumed or released is left alone.
pub async fn settle<'e, E>(db: E, reservation_ids: &[String], state: &str, now: i64) -> Result<(), sqlx::Error>
where
    E: sqlx::PgExecutor<'e>,
{
    if reservation_ids.is_empty() {
        return Ok(());
    }
    sqlx::query("UPDATE cloud_team_requests SET state = $1, settled_at = $2 WHERE id = ANY($3) AND state = 'reserved'")
        .bind(state)
        .bind(now)
        .bind(reservation_ids)
        .execute(db)
        .await?;
    Ok(())
}

/// Reserved plus consumed units of each `requests` row in that row's current window, in one
/// query; a row with nothing counted is left out.
async fn count_requests(db: &PgPool, rows: &[&LimitRow], now: i64) -> Result<HashMap<String, i64>, sqlx::Error> {
    if rows.is_empty() {
        return Ok(HashMap::new());
    }
    let ids: Vec<&str> = rows.iter().map(|row| row.id.as_str()).collect();
    let generations: Vec<i32> = rows.iter().map(|row| row.reset_generation).collect();
    let starts: Vec<i64> = rows.iter().map(|row| row.window(now).start).collect();
    let counted: Vec<(String, i64)> = sqlx::query_as(
        "SELECT b.id, (SELECT COUNT(*) FROM cloud_team_requests r WHERE r.limit_id = b.id AND r.reset_generation = b.generation
                       AND r.created_at >= b.start AND r.state <> 'released')
         FROM unnest($1::text[], $2::int4[], $3::int8[]) AS b(id, generation, start)",
    )
    .bind(&ids)
    .bind(&generations)
    .bind(&starts)
    .fetch_all(db)
    .await?;
    Ok(counted.into_iter().filter(|(_, count)| *count > 0).collect())
}

/// [`count_requests`] for limit rows read back by id.
#[cfg(test)]
pub async fn requests_used(db: &PgPool, limit_ids: &[String], now: i64) -> Result<HashMap<String, i64>, sqlx::Error> {
    let rows = sqlx::query(&format!("SELECT {SELECT_LIMIT_COLUMNS} FROM cloud_team_limits WHERE id = ANY($1)"))
        .bind(limit_ids)
        .fetch_all(db)
        .await?;
    let rows: Vec<LimitRow> = rows.iter().map(LimitRow::from_row).collect::<Result<_, _>>()?;
    count_requests(db, &rows.iter().collect::<Vec<_>>(), now).await
}

/// What each row has used in its current window: reserved plus consumed units for `requests`,
/// the estimated spend for `usd` (a member's over the shares that count for them, a cap's over
/// every borrower), and nothing for `unlimited`. Every reader — the Team page, the Providers
/// bars, admission — goes through this one calculation.
pub async fn limits_used(db: &PgPool, rows: &[&LimitRow], team: &TeamFacts, now: i64) -> Result<HashMap<String, f64>, sqlx::Error> {
    let requests: Vec<&LimitRow> = rows.iter().copied().filter(|row| row.kind == LimitKind::Requests).collect();
    let counts = count_requests(db, &requests, now).await?;
    let every_share: Vec<String> = team.shares.iter().map(|share| share.account_id.clone()).collect();
    let mut used = HashMap::with_capacity(rows.len());
    for row in rows {
        let value = match row.kind {
            LimitKind::Requests => counts.get(&row.id).copied().unwrap_or(0) as f64,
            LimitKind::Unlimited => 0.0,
            LimitKind::Usd => {
                let is_cap = matches!(parse_scope(&row.scope), Some(LimitScope::Share(_)));
                let member_shares;
                let (counted, borrowers): (&[String], Vec<String>) = if is_cap {
                    // A cap row lives under its sharer's member id.
                    let borrowers: Vec<String> = team.member_user_ids.iter().filter(|user| **user != row.member_user_id).cloned().collect();
                    (&every_share, borrowers)
                } else {
                    let Some(scope) = parse_scope(&row.scope) else {
                        used.insert(row.id.clone(), 0.0);
                        continue;
                    };
                    member_shares = counted_accounts(&team.shares, &row.member_user_id, &scope);
                    (&member_shares, Vec::new())
                };
                usd_spend(
                    db,
                    UsdSpendQuery {
                        member_user_id: &row.member_user_id,
                        borrower_user_ids: &borrowers,
                        scope: &row.scope,
                        window_start: row.window(now).start,
                        reset_at: row.reset_at,
                        shared_account_ids: counted,
                    },
                )
                .await?
            }
        };
        used.insert(row.id.clone(), value);
    }
    Ok(used)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use crate::teams::windows::window_start;

    fn row(scope: &str) -> LimitRow {
        LimitRow {
            id: scope.into(),
            member_user_id: "member".into(),
            scope: scope.into(),
            kind: LimitKind::Requests,
            interval: LimitInterval::Daily,
            ceiling: 1.0,
            reset_anchor: None,
            utc_offset_minutes: 0,
            period_start: None,
            reset_at: None,
            reset_generation: 0,
            revision: 0,
        }
    }

    #[test]
    fn parses_the_scope_grammar_and_rejects_malformed_rows() {
        assert_eq!(parse_scope("pool:owner"), Some(LimitScope::Pool("owner".into())));
        assert_eq!(
            parse_scope("pool:owner/claude-code"),
            Some(LimitScope::PoolProvider { sharer_user_id: "owner".into(), provider: "claude-code".into() })
        );
        // The pre-pool scopes no longer parse: cloud_0006 rewrote every stored one.
        assert_eq!(parse_scope("account:acct_1"), Some(LimitScope::Account("acct_1".into())));
        // Account ids never contain a slash, so a slashed model name survives.
        assert_eq!(
            parse_scope("model:acct_1/anthropic/claude-sonnet-4"),
            Some(LimitScope::Model { account_id: "acct_1".into(), upstream_model: "anthropic/claude-sonnet-4".into() })
        );
        assert_eq!(parse_scope("share:acct_1"), Some(LimitScope::Share("acct_1".into())));
        assert_eq!(parse_scope("share:acct_1").expect("cap").account_id(), Some("acct_1"));
        for bad in ["", "team", "provider:claude-code", "pool:", "pool:/codex", "pool:owner/", "account:", "share:", "model:acct_1", "model:acct_1/", "model:/m", "everything"] {
            assert_eq!(parse_scope(bad), None, "{bad} should not parse");
        }
        assert_eq!(
            parse_limit(&json!({ "scope": "pool:owner", "kind": "requests", "interval": "daily", "ceiling": 0 })).expect("valid").ceiling,
            0.0
        );
        assert_eq!(parse_limit(&json!({ "scope": "pool:owner", "kind": "usd", "interval": "total", "ceiling": 2.5 })).expect("valid").ceiling, 2.5);
        // An unlimited row has exactly one shape: nothing to count, nothing to reset.
        assert_eq!(
            parse_limit(&json!({ "scope": "account:acct_1", "kind": "unlimited", "interval": "total", "ceiling": 0 })).expect("valid").kind,
            LimitKind::Unlimited
        );
        for bad in [
            json!({ "scope": "pool:owner", "kind": "unlimited", "interval": "weekly", "ceiling": 0 }),
            json!({ "scope": "pool:owner", "kind": "unlimited", "interval": "total", "ceiling": 5 }),
        ] {
            assert!(parse_limit(&bad).is_none());
        }
        for bad in [
            json!({ "scope": "pool:owner", "kind": "requests", "interval": "daily", "ceiling": 1.5 }),
            json!({ "scope": "pool:owner", "kind": "requests", "interval": "hourly", "ceiling": 1 }),
            json!({ "scope": "pool:owner", "kind": "tokens", "interval": "daily", "ceiling": 1 }),
            json!({ "scope": "pool:owner", "kind": "usd", "interval": "daily", "ceiling": -1 }),
            json!({ "scope": "bogus", "kind": "usd", "interval": "daily", "ceiling": 1 }),
            json!({ "scope": "pool:owner", "kind": "requests", "interval": "total", "ceiling": 1, "resetAt": 10 }),
            Value::Null,
        ] {
            assert_eq!(parse_limit(&bad), None, "{bad} should not parse");
        }
    }

    #[test]
    fn matches_every_scope_that_covers_a_candidate_cumulatively() {
        let rows: Vec<LimitRow> = [
            "pool:owner",
            "pool:owner/claude-code",
            "pool:owner/codex",
            "pool:other",
            "pool:other/claude-code",
            "account:acct_1",
            "account:acct_2",
            "model:acct_1/claude-sonnet-4",
            "model:acct_1/claude-opus-4",
            "share:acct_1",
            "not a scope",
        ]
        .into_iter()
        .map(row)
        .collect();
        let scopes = |target: AttemptTarget<'_>| matching_limits(&rows, &target).into_iter().map(|r| r.scope.clone()).collect::<Vec<_>>();
        assert_eq!(
            scopes(AttemptTarget { sharer_user_id: "owner", provider: "claude-code", account_id: "acct_1", upstream_model: "claude-sonnet-4" }),
            ["pool:owner", "pool:owner/claude-code", "account:acct_1", "model:acct_1/claude-sonnet-4"]
        );
        assert_eq!(
            scopes(AttemptTarget { sharer_user_id: "owner", provider: "claude-code", account_id: "acct_1", upstream_model: "claude-haiku-4" }),
            ["pool:owner", "pool:owner/claude-code", "account:acct_1"]
        );
        assert_eq!(
            scopes(AttemptTarget { sharer_user_id: "owner", provider: "codex", account_id: "acct_2", upstream_model: "gpt-5" }),
            ["pool:owner", "pool:owner/codex", "account:acct_2"]
        );
        // Covering is broader: any model row opens its account.
        assert_eq!(
            covering_limits(&rows, "owner", "claude-code", "acct_1").into_iter().map(|r| r.scope.clone()).collect::<Vec<_>>(),
            ["pool:owner", "pool:owner/claude-code", "account:acct_1", "model:acct_1/claude-sonnet-4", "model:acct_1/claude-opus-4"]
        );
    }

    use crate::teams::store::{create_team, list_limits, replace_limits, reset_limit, set_shares, TeamRow};
    use crate::test_support::{test_pool, seed_account, seed_user, skip_without_db};
    use crate::time_utils::utc_ms;
    use sqlx::PgPool;

    /// 2026-09-13T12:00:00Z, a Sunday.
    fn now_ms() -> i64 {
        utc_ms(2026, 8, 13, 12, 0, 0, 0)
    }

    /// An owner with three accounts, a member with one of their own,
    /// and a team the member belongs to.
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
        let team = create_team(&pool, "owner", "Team", now).await.expect("create team").expect("team");
        sqlx::query("INSERT INTO cloud_team_members (team_id, user_id, role, joined_at) VALUES ($1, 'member', 'member', $2)")
            .bind(&team.id)
            .bind(now)
            .execute(&pool)
            .await
            .expect("add member");
        Some((pool, team))
    }

    fn input(scope: &str, kind: LimitKind, interval: LimitInterval, ceiling: f64) -> LimitInput {
        LimitInput { id: None, revision: None, reset_at: None, utc_offset_minutes: None, scope: scope.into(), kind, interval, ceiling }
    }

    async fn seed_logs(pool: &PgPool) {
        let rows: [(&str, &str, &str, &str, f64, i64); 7] = [
            ("l1", "member", "claude-code", "claude-code/claude-sonnet-4", 1.0, utc_ms(2026, 8, 13, 1, 0, 0, 0)),
            ("l2", "member", "claude-code", "claude-code/claude-opus-4", 2.0, utc_ms(2026, 8, 13, 2, 0, 0, 0)),
            ("l3", "member", "codex", "codex/gpt-5", 4.0, utc_ms(2026, 8, 13, 3, 0, 0, 0)),
            ("l4", "member", "claude-code", "claude-code/claude-sonnet-4", 8.0, utc_ms(2026, 8, 8, 0, 0, 0, 0)),
            ("l5", "member", "claude-code", "claude-code/claude-sonnet-4", 16.0, utc_ms(2026, 7, 30, 0, 0, 0, 0)),
            ("l6", "member", "claude-code", "claude-code/claude-sonnet-4", 32.0, utc_ms(2026, 8, 13, 4, 0, 0, 0)),
            ("l7", "owner", "claude-code", "claude-code/claude-sonnet-4", 64.0, utc_ms(2026, 8, 13, 5, 0, 0, 0)),
        ];
        for (index, (id, user, provider, model, cost, created)) in rows.into_iter().enumerate() {
            let account = if id == "l3" { "acct_2" } else if id == "l6" { "acct_theirs" } else { "acct_1" };
            sqlx::query(
                "INSERT INTO request_logs (id, user_id, provider, model, account_id, status_code, latency_ms, cost, created_at)
                 VALUES ($1, $2, $3, $4, $5, 200, 1, $6, $7)",
            )
            .bind(id)
            .bind(user)
            .bind(provider)
            .bind(model)
            .bind(account)
            .bind(cost)
            .bind(iso_from_ms(created))
            .execute(pool)
            .await
            .unwrap_or_else(|e| panic!("seed log {index}: {e}"));
        }
    }

    #[tokio::test]
    async fn usd_sums_honour_the_scope_filters_and_the_window() {
        let Some((pool, team)) = fixture().await else { return skip_without_db() };
        let now = now_ms();
        set_shares(&pool, &team.id, "owner", &["acct_1".to_string(), "acct_2".to_string()], now).await.expect("share");
        seed_logs(&pool).await;
        let shared = ["acct_1".to_string(), "acct_2".to_string()];
        let spend = |scope: &'static str, interval: LimitInterval| {
            let pool = pool.clone();
            let shared = shared.clone();
            async move {
                usd_spend(
                    &pool,
                    UsdSpendQuery { member_user_id: "member", borrower_user_ids: &[], scope, window_start: window_start(interval, now), shared_account_ids: &shared, reset_at: None },
                )
                .await
                .expect("spend")
            }
        };
        assert_eq!(spend("pool:owner", LimitInterval::Daily).await, 7.0);
        assert_eq!(spend("pool:owner/claude-code", LimitInterval::Daily).await, 3.0);
        assert_eq!(spend("account:acct_1", LimitInterval::Daily).await, 3.0);
        // A model scope stores the bare upstream model and is matched against the canonical id
        // built from the account's own provider.
        assert_eq!(spend("model:acct_1/claude-sonnet-4", LimitInterval::Daily).await, 1.0);
        assert_eq!(spend("model:acct_2/gpt-5", LimitInterval::Daily).await, 4.0);
        assert_eq!(spend("model:acct_1/claude-code/claude-sonnet-4", LimitInterval::Daily).await, 0.0);
        // An account nobody shared, and another member's traffic, never count.
        assert_eq!(spend("account:acct_theirs", LimitInterval::Total).await, 0.0);
        assert_eq!(spend("pool:owner", LimitInterval::Weekly).await, 15.0);
        assert_eq!(spend("pool:owner", LimitInterval::Monthly).await, 15.0);
        assert_eq!(spend("pool:owner", LimitInterval::Total).await, 31.0);
        assert_eq!(
            usd_spend(&pool, UsdSpendQuery { member_user_id: "member", borrower_user_ids: &[], scope: "pool:owner", window_start: 0, shared_account_ids: &[], reset_at: None })
                .await
                .expect("spend"),
            0.0
        );
    }

    #[tokio::test]
    async fn excludes_delayed_usd_logs_begun_before_a_reset_without_deleting_them() {
        let Some((pool, team)) = fixture().await else { return skip_without_db() };
        let now = now_ms();
        set_shares(&pool, &team.id, "owner", &["acct_1".to_string()], now).await.expect("share");
        for (id, cost, started, created) in [
            ("old-flight", 9.0, Some(now - 1000), now + 10_000),
            ("new-flight", 2.0, Some(now + 1), now + 11_000),
            ("legacy", 3.0, None, now - 2000),
        ] {
            sqlx::query(
                "INSERT INTO request_logs (id, user_id, provider, model, account_id, status_code, latency_ms, cost, started_at, created_at)
                 VALUES ($1, 'member', 'claude-code', 'claude-code/m', 'acct_1', 200, 1, $2, $3, $4)",
            )
            .bind(id)
            .bind(cost)
            .bind(started.map(iso_from_ms))
            .bind(iso_from_ms(created))
            .execute(&pool)
            .await
            .expect("seed log");
        }
        let shared = ["acct_1".to_string()];
        let all = usd_spend(&pool, UsdSpendQuery { member_user_id: "member", borrower_user_ids: &[], scope: "pool:owner", window_start: 0, shared_account_ids: &shared, reset_at: None })
            .await
            .expect("spend");
        assert_eq!(all, 14.0);
        let after_reset =
            usd_spend(&pool, UsdSpendQuery { member_user_id: "member", borrower_user_ids: &[], scope: "pool:owner", window_start: now, shared_account_ids: &shared, reset_at: Some(now) })
                .await
                .expect("spend");
        assert_eq!(after_reset, 2.0);
        let kept: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM request_logs").fetch_one(&pool).await.expect("count");
        assert_eq!(kept, 3);
    }

    async fn ledger_fixture() -> Option<(PgPool, Vec<String>)> {
        let (pool, team) = fixture().await?;
        let now = now_ms();
        set_shares(&pool, &team.id, "owner", &["acct_1".to_string()], now).await.expect("share");
        replace_limits(
            &pool,
            &team.id,
            "owner",
            "member",
            &[
                input("pool:owner", LimitKind::Requests, LimitInterval::Daily, 3.0),
                input("account:acct_1", LimitKind::Requests, LimitInterval::Monthly, 5.0),
            ],
            now,
        )
        .await
        .expect("set limits");
        let ids = list_limits(&pool, &team.id, Some("member")).await.expect("limits").into_iter().map(|row| row.id).collect();
        Some((pool, ids))
    }

    #[tokio::test]
    async fn never_admits_more_than_the_ceiling_under_concurrency() {
        let Some((pool, ids)) = ledger_fixture().await else { return skip_without_db() };
        let now = now_ms();
        let mut set = tokio::task::JoinSet::new();
        for _ in 0..12 {
            let pool = pool.clone();
            let ids = ids.clone();
            set.spawn(async move { reserve(&pool, &ids, "member", now).await.expect("reserve") });
        }
        let mut admitted = 0;
        while let Some(result) = set.join_next().await {
            if result.expect("task").is_some() {
                admitted += 1;
            }
        }
        assert_eq!(admitted, 3);
        let used = requests_used(&pool, &ids, now).await.expect("used");
        let mut counts: Vec<i64> = used.values().copied().collect();
        counts.sort();
        assert_eq!(counts, [3, 3]);
    }

    #[tokio::test]
    async fn rolls_back_the_units_it_took_when_a_later_limit_is_exhausted() {
        let Some((pool, ids)) = ledger_fixture().await else { return skip_without_db() };
        let now = now_ms();
        let rows = sqlx::query_scalar::<_, String>("SELECT id FROM cloud_team_limits WHERE scope = 'pool:owner'").fetch_one(&pool).await.expect("team limit");
        let team_limit = vec![rows];
        let account_limit: Vec<String> = ids.iter().filter(|id| !team_limit.contains(id)).cloned().collect();
        // Fill the daily team row only; the monthly account row still has room.
        for _ in 0..3 {
            assert!(reserve(&pool, &team_limit, "member", now).await.expect("reserve").is_some());
        }
        assert!(reserve(&pool, &ids, "member", now).await.expect("reserve").is_none());
        assert_eq!(requests_used(&pool, &account_limit, now).await.expect("used").values().copied().sum::<i64>(), 0);
    }

    #[tokio::test]
    async fn settles_once_frees_released_units_and_keeps_a_consumed_one() {
        let Some((pool, ids)) = ledger_fixture().await else { return skip_without_db() };
        let now = now_ms();
        let first = reserve(&pool, &ids, "member", now).await.expect("reserve").expect("admitted");
        settle(&pool, &first, "released", now).await.expect("settle");
        settle(&pool, &first, "consumed", now).await.expect("idempotent");
        assert!(requests_used(&pool, &ids, now).await.expect("used").is_empty());
        let second = reserve(&pool, &ids, "member", now).await.expect("reserve").expect("admitted");
        settle(&pool, &second, "consumed", now).await.expect("settle");
        settle(&pool, &second, "consumed", now).await.expect("idempotent");
        let mut counts: Vec<i64> = requests_used(&pool, &ids, now).await.expect("used").values().copied().collect();
        counts.sort();
        assert_eq!(counts, [1, 1]);
        let states: Vec<(String, i64)> = sqlx::query_as("SELECT state, COUNT(*) FROM cloud_team_requests GROUP BY state ORDER BY state")
            .fetch_all(&pool)
            .await
            .expect("states");
        assert_eq!(states, [("consumed".to_string(), 2), ("released".to_string(), 2)]);
    }

    #[tokio::test]
    async fn a_reset_after_the_decision_is_admitted_against_the_reset_row() {
        let Some((pool, team)) = fixture().await else { return skip_without_db() };
        let now = now_ms();
        replace_limits(&pool, &team.id, "owner", "member", &[input("pool:owner", LimitKind::Requests, LimitInterval::Daily, 1.0)], now).await.expect("set limits");
        let decided = list_limits(&pool, &team.id, Some("member")).await.expect("limits").remove(0);
        assert!(reserve_charges(&pool, &[&decided], now).await.expect("reserve").is_some());
        // The owner resets the full row between the attempt's decision and its reservation.
        assert!(reset_limit(&pool, &team.id, "member", &decided.id, decided.revision, now + 1).await.expect("reset"));
        let admitted = reserve_charges(&pool, &[&decided], now + 2).await.expect("reserve").expect("admitted against the reset row");
        assert_eq!(admitted.len(), 1);
        assert!(reserve_charges(&pool, &[&decided], now + 3).await.expect("reserve").is_none());
    }

    #[tokio::test]
    async fn reserves_nothing_for_a_usd_limit() {
        let Some((pool, team)) = fixture().await else { return skip_without_db() };
        let now = now_ms();
        replace_limits(&pool, &team.id, "owner", "member", &[input("pool:owner", LimitKind::Usd, LimitInterval::Daily, 5.0)], now).await.expect("set limits");
        let usd = list_limits(&pool, &team.id, Some("member")).await.expect("limits")[0].id.clone();
        assert!(reserve(&pool, &[usd], "member", now).await.expect("reserve").is_none());
        assert_eq!(reserve(&pool, &[], "member", now).await.expect("reserve"), Some(Vec::new()));
    }
}
