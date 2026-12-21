//! Team HTTP endpoints (docs/teams.md § HTTP).
//!
//! Session-authenticated with the same Origin rule as the app connect routes; every response uses
//! the `{"error": "<message>"}` envelope in `http/errors.rs`. Owner-only routes answer 403 to
//! a member and 404 to somebody with no team, so membership is never disclosed.

use std::collections::HashMap;

use axum::extract::{Path, Query, Request, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::routing::{delete, get, post, put};
use axum::{Json, Router};
use http_body_util::BodyExt;
use kano_proxy_core::auth::session::SessionUser;
use kano_proxy_core::providers::ProviderId;
use kano_proxy_core::AppState;
use serde_json::{json, Map, Value};
use sqlx::{PgPool, Row};

use super::limits::{covers, limits_used, not_sharers_off_use, parse_limit, parse_scope, scope_pool, share_scope, LimitInput, LimitKind, LimitRow, LimitScope, ShareRef};
use super::store::{
    create_invite, create_team, delete_invite, delete_team, join_team, list_caps, list_invitations, list_invites, list_limits, list_members,
    list_shares, membership, pool_limits, remove_member, reset_limit, set_access, set_caps, set_limits, set_shares, set_sharing, team_facts, user_label,
    withdraw_share,
    JoinResult, LimitVersion, Membership, MemberRow, SetLimitsError, ShareRejection, ShareRow, TeamRow,
};
use crate::http::errors::api_error;
use crate::http::guard::{check, no_store};

const UNAUTHORIZED: &str = "Sign in to manage your team";
const NO_TEAM: &str = "You do not belong to a team";
const OWNER_ONLY: &str = "Only the team owner can do that";
const NOT_SHARED: &str = "That account is not shared with your team";
const SHARER_ONLY: &str = "Only the member who shared it can do that";
const STALE_LIMITS: &str = "Refresh the limits before saving";
/// How far back `GET /api/team/usage` reaches: `request_logs` retention.
const USAGE_REACH_MS: i64 = 90 * 86_400_000;

pub fn team_routes() -> Router<AppState> {
    Router::new()
        .route("/api/team", get(view).post(create).delete(disband))
        .route("/api/team/invites", post(invite))
        .route("/api/team/invites/{id}", delete(revoke))
        .route("/api/team/join", post(join))
        .route("/api/team/members/{userId}", delete(remove))
        .route("/api/team/shares", put(shares))
        .route("/api/team/shares/{accountId}", delete(unshare))
        .route("/api/team/shares/{accountId}/sharing", put(put_sharing))
        .route("/api/team/shares/{accountId}/access", put(put_access))
        .route("/api/team/shares/{accountId}/caps", put(put_caps))
        .route("/api/team/shares/{accountId}/caps/{limitId}/reset", post(reset_cap))
        .route("/api/team/members/{userId}/limits", put(put_limits))
        .route("/api/team/members/{userId}/limits/{limitId}/reset", post(reset))
        .route("/api/team/usage", get(usage))
}

// A refusal is an `axum::Response`, which clippy calls a large `Err`; boxing it would only
// move the same bytes to the heap on a path that is about to return that very response.
#[allow(clippy::result_large_err)]
async fn session_of(state: &AppState, req: &mut Request) -> Result<SessionUser, Response> {
    match check(state, req, UNAUTHORIZED).await {
        Some(response) => Err(response),
        None => Ok(req.extensions().get::<SessionUser>().cloned().expect("check inserted the session")),
    }
}

/// Resolves the caller's team and rejects non-owners, for the owner-only routes.
#[allow(clippy::result_large_err)]
async fn owned(db: &PgPool, user_id: &str) -> Result<TeamRow, Response> {
    match membership(db, user_id).await {
        Err(error) => Err(storage_error(error)),
        Ok(None) => Err(api_error(StatusCode::NOT_FOUND, NO_TEAM)),
        Ok(Some(found)) if !found.is_owner() => Err(api_error(StatusCode::FORBIDDEN, OWNER_ONLY)),
        Ok(Some(found)) => Ok(found.team),
    }
}

/// Resolves the caller's team, for the routes every member may use.
#[allow(clippy::result_large_err)]
async fn member_of(db: &PgPool, user_id: &str) -> Result<Membership, Response> {
    match membership(db, user_id).await {
        Err(error) => Err(storage_error(error)),
        Ok(None) => Err(api_error(StatusCode::NOT_FOUND, NO_TEAM)),
        Ok(Some(found)) => Ok(found),
    }
}

fn storage_error(error: sqlx::Error) -> Response {
    tracing::error!(%error, "team storage error");
    api_error(StatusCode::SERVICE_UNAVAILABLE, "Try again shortly")
}

async fn json_body(req: Request) -> Option<Map<String, Value>> {
    let bytes = req.into_body().collect().await.ok()?.to_bytes();
    match serde_json::from_slice::<Value>(&bytes) {
        Ok(Value::Object(object)) => Some(object),
        _ => None,
    }
}

fn string_list(value: Option<&Value>) -> Option<Vec<String>> {
    let items = value?.as_array()?;
    let mut out = Vec::with_capacity(items.len());
    for item in items {
        let text = item.as_str()?;
        if text.is_empty() {
            return None;
        }
        out.push(text.to_string());
    }
    Some(out)
}

fn ok(value: Value) -> Response {
    no_store(Json(value).into_response())
}

/// `expectedLimits: [{ id, revision }]`, the revision guard every full-list write must carry:
/// without it a write could replace rows it never read.
#[allow(clippy::result_large_err)]
fn expected_versions(body: &Map<String, Value>) -> Result<Vec<LimitVersion>, Response> {
    match body.get("expectedLimits") {
        Some(Value::Array(items)) => {
            let mut versions = Vec::with_capacity(items.len());
            for item in items {
                let id = item.get("id").and_then(Value::as_str);
                let revision = item.get("revision").and_then(Value::as_i64).filter(|v| *v >= 0);
                match (id, revision) {
                    (Some(id), Some(revision)) => versions.push(LimitVersion { id: id.to_string(), revision: revision as i32 }),
                    _ => return Err(api_error(StatusCode::CONFLICT, STALE_LIMITS)),
                }
            }
            Ok(versions)
        }
        _ => Err(api_error(StatusCode::CONFLICT, STALE_LIMITS)),
    }
}

fn write_error(error: SetLimitsError) -> Response {
    match error {
        SetLimitsError::Conflict => api_error(StatusCode::CONFLICT, &SetLimitsError::Conflict.to_string()),
        SetLimitsError::InvalidSchedule => api_error(StatusCode::BAD_REQUEST, &SetLimitsError::InvalidSchedule.to_string()),
        SetLimitsError::NotShared => api_error(StatusCode::NOT_FOUND, NOT_SHARED),
        SetLimitsError::ForeignScope => api_error(StatusCode::BAD_REQUEST, &SetLimitsError::ForeignScope.to_string()),
        SetLimitsError::Db(error) => storage_error(error),
    }
}

/// One limit or cap with what it has used: reserved plus consumed units for `requests`, the
/// window's estimated spend for `usd`. An `unlimited` row counts nothing and reads as zero.
fn limit_view(row: &LimitRow, used: &HashMap<String, f64>, now: i64) -> Value {
    let used = used.get(&row.id).copied().unwrap_or(0.0);
    json!({
        "id": row.id,
        "scope": row.scope,
        "kind": row.kind.as_str(),
        "interval": row.interval.as_str(),
        "ceiling": row.ceiling,
        "used": used,
        "revision": row.revision,
        "resetAt": row.reset_anchor,
        "utcOffsetMinutes": row.utc_offset_minutes,
        "nextResetAt": row.window(now).end,
    })
}

async fn limit_views(db: &PgPool, team: &TeamRow, rows: &[LimitRow], now: i64) -> Result<Vec<Value>, sqlx::Error> {
    let (members, shares) = tokio::try_join!(list_members(db, &team.id), list_shares(db, &team.id))?;
    let used = limits_used(db, &rows.iter().collect::<Vec<_>>(), &team_facts(&members, &shares), now).await?;
    Ok(rows.iter().map(|row| limit_view(row, &used, now)).collect())
}

/// Whether one of `user`'s rows in the share's pool covers it. `limits` is the team's member
/// rows, caps excluded.
fn covered(share: &ShareRow, user: &str, limits: &[LimitRow]) -> bool {
    limits.iter().any(|row| row.member_user_id == user && covers(row, &share.sharer_user_id, &share.provider, &share.account_id))
}

/// Whether `user` may use `share` right now: its sharer always; nobody else while its slug is
/// tied with another share's or while it is off; otherwise every member on a Public share, and on
/// a Restricted one every member one of whose rows in its pool covers it, the team owner only
/// that way (docs/teams.md § Limits "Access").
fn may_use(share: &ShareRow, user: &str, limits: &[LimitRow]) -> bool {
    share.sharer_user_id == user || (!share.prefix_taken && share.off_since.is_none() && (share.public || covered(share, user, limits)))
}

/// Everything the Team page reads about a team, as committed right now.
struct TeamSnapshot {
    team: TeamRow,
    members: Vec<MemberRow>,
    shares: Vec<ShareRow>,
    /// Every member's limit rows, caps excluded.
    limits: Vec<LimitRow>,
    caps: Vec<LimitRow>,
    /// Used amounts of every cap, and of the limit rows the caller may read.
    used: HashMap<String, f64>,
    /// `(user_id, slug)` of every custom and CLI provider the members own.
    slugs: Vec<(String, String)>,
}

async fn snapshot(db: &PgPool, team: &TeamRow, caller: &str, now: i64) -> Result<TeamSnapshot, sqlx::Error> {
    let (members, shares, limits, caps) =
        tokio::try_join!(list_members(db, &team.id), list_shares(db, &team.id), list_limits(db, &team.id, None), list_caps(db, &team.id))?;
    let facts = team_facts(&members, &shares);
    // The caller's own rows in every pool, and every row of their own pool; nobody reads another
    // pool's rows for someone else.
    let readable: Vec<&LimitRow> = limits
        .iter()
        .filter(|row| row.member_user_id == caller || parse_scope(&row.scope).is_some_and(|scope| scope_pool(&scope, &facts.shares) == Some(caller)))
        .chain(caps.iter())
        .collect();
    let used = limits_used(db, &readable, &facts, now).await?;
    let slugs = if shares.iter().any(|share| share.endpoint.is_some()) {
        let member_ids: Vec<String> = members.iter().map(|member| member.user_id.clone()).collect();
        sqlx::query(
            "SELECT user_id, slug FROM custom_providers WHERE user_id = ANY($1)
             UNION ALL SELECT user_id, slug FROM cli_providers WHERE user_id = ANY($1)",
        )
        .bind(&member_ids)
        .fetch_all(db)
        .await?
        .into_iter()
        .map(|row| (row.get("user_id"), row.get("slug")))
        .collect()
    } else {
        Vec::new()
    };
    Ok(TeamSnapshot { team: team.clone(), members, shares, limits, caps, used, slugs })
}

impl TeamSnapshot {
    fn exhausted(&self, row: &LimitRow) -> bool {
        row.kind != LimitKind::Unlimited && self.used.get(&row.id).copied().unwrap_or(0.0) >= row.ceiling
    }

    /// When the latest of these exhausted rows next resets; `None` when one never does.
    fn reset_of(rows: &[&LimitRow], now: i64) -> Option<i64> {
        let ends: Option<Vec<i64>> = rows.iter().map(|row| row.window(now).end).collect();
        ends.and_then(|ends| ends.into_iter().max())
    }

    fn caps_of(&self, share: &ShareRow) -> Vec<&LimitRow> {
        let scope = share_scope(&share.account_id);
        self.caps.iter().filter(|cap| cap.scope == scope && cap.member_user_id == share.sharer_user_id).collect()
    }

    /// The share as `caller` may use it right now (docs/teams.md § HTTP `status`).
    fn status(&self, share: &ShareRow, caller: &str, now: i64) -> (&'static str, Option<i64>) {
        if share.prefix_taken {
            return ("prefix_taken", None);
        }
        if share.off_since.is_some() {
            return ("sharing_off", None);
        }
        // A sharer's own share is theirs to use, like any unshared account, the team owner's too.
        if share.sharer_user_id == caller {
            return ("active", None);
        }
        if share.endpoint.is_some() && self.slugs.iter().any(|(user, slug)| user == caller && *slug == share.provider) {
            return ("shadowed", None);
        }
        if !may_use(share, caller, &self.limits) {
            return ("no_access", None);
        }
        let whole: Vec<&LimitRow> = self
            .limits
            .iter()
            .filter(|row| row.member_user_id == caller)
            .filter(|row| match parse_scope(&row.scope) {
                Some(LimitScope::Pool(sharer)) => sharer == share.sharer_user_id,
                Some(LimitScope::PoolProvider { sharer_user_id, provider }) => sharer_user_id == share.sharer_user_id && provider == share.provider,
                Some(LimitScope::Account(id)) => id == share.account_id,
                _ => false,
            })
            .filter(|row| self.exhausted(row))
            .collect();
        if !whole.is_empty() {
            return ("limit_reached", Self::reset_of(&whole, now));
        }
        let full: Vec<&LimitRow> = self.caps_of(share).into_iter().filter(|cap| self.exhausted(cap)).collect();
        if !full.is_empty() {
            return ("cap_reached", Self::reset_of(&full, now));
        }
        ("active", None)
    }

    fn share_view(&self, share: &ShareRow, caller: &str, now: i64) -> Value {
        let mine = share.sharer_user_id == caller;
        let is_owner = self.team.owner_user_id == caller;
        let (status, status_reset_at) = self.status(share, caller, now);
        let limit_count = (mine || is_owner).then(|| {
            self.limits
                .iter()
                .filter(|row| matches!(parse_scope(&row.scope), Some(LimitScope::Account(id) | LimitScope::Model { account_id: id, .. }) if id == share.account_id))
                .count()
        });
        let shadowed_for = (mine || is_owner).then(|| {
            let Some(_) = share.endpoint else { return Vec::new() };
            self.members
                .iter()
                .filter(|member| member.user_id != share.sharer_user_id)
                .filter(|member| self.slugs.iter().any(|(user, slug)| *user == member.user_id && *slug == share.provider))
                .map(|member| member.user_id.clone())
                .collect::<Vec<_>>()
        });
        json!({
            "accountId": share.account_id,
            "provider": share.provider,
            "kind": match &share.endpoint {
                Some(endpoint) if endpoint.cli => "cli",
                Some(_) => "endpoint",
                None => "account",
            },
            "label": share.display_label(),
            "sharedBy": { "userId": share.sharer_user_id, "label": share.sharer_label() },
            "mine": mine,
            "access": if share.public { "public" } else { "restricted" },
            "on": share.off_since.is_none(),
            "offSince": share.off_since,
            "status": status,
            "statusResetAt": status_reset_at,
            "caps": self.caps_of(share).into_iter().map(|cap| limit_view(cap, &self.used, now)).collect::<Vec<_>>(),
            "limitCount": limit_count,
            "shadowedFor": shadowed_for,
        })
    }

    /// The shares `caller` reads: their own, every Public share, and every Restricted share a row
    /// of theirs covers (on or off, so a borrower sees it went off); the team owner reads every
    /// share, since they may remove any. A teammate's Restricted share the caller holds no row on
    /// is never sent, label included (docs/teams.md § HTTP).
    fn visible(&self, share: &ShareRow, caller: &str) -> bool {
        self.team.owner_user_id == caller || share.sharer_user_id == caller || share.public || covered(share, caller, &self.limits)
    }

    fn share_views(&self, caller: &str, now: i64) -> Vec<Value> {
        self.shares.iter().filter(|share| self.visible(share, caller)).map(|share| self.share_view(share, caller, now)).collect()
    }

    /// `member`'s rows in every pool: what the caller reads of their own.
    fn limits_of(&self, member: &str, now: i64) -> Vec<Value> {
        self.limits.iter().filter(|row| row.member_user_id == member).map(|row| limit_view(row, &self.used, now)).collect()
    }

    /// `member`'s rows in `sharer`'s pool: what that sharer edits.
    fn pool_limits_of(&self, sharer: &str, member: &str, now: i64) -> Vec<Value> {
        let refs: Vec<ShareRef> = self.shares.iter().map(ShareRow::share_ref).collect();
        self.limits
            .iter()
            .filter(|row| row.member_user_id == member && member != sharer)
            .filter(|row| parse_scope(&row.scope).is_some_and(|scope| scope_pool(&scope, &refs) == Some(sharer)))
            .map(|row| limit_view(row, &self.used, now))
            .collect()
    }
}

async fn view(State(state): State<AppState>, mut req: Request) -> Response {
    let session = match session_of(&state, &mut req).await {
        Ok(session) => session,
        Err(response) => return response,
    };
    let db = state.pool();
    let now = state.now_ms();
    let found = match membership(db, &session.user.id).await {
        Ok(found) => found,
        Err(error) => return storage_error(error),
    };
    let Some(found) = found else {
        // A caller with no team sees the invitations addressed to their own Google email;
        // accepting one is the only way to join a team.
        let email = session.user.email.trim().to_lowercase();
        let invitations = match list_invitations(db, &email, now).await {
            Ok(invitations) => invitations,
            Err(error) => return storage_error(error),
        };
        return ok(json!({
            "team": Value::Null,
            "invitations": invitations.iter().map(|invitation| json!({
                "id": invitation.id,
                "teamName": invitation.team_name,
                "ownerLabel": user_label(invitation.owner_name.clone(), &invitation.owner_email),
                "createdAt": invitation.created_at,
            })).collect::<Vec<_>>(),
        }));
    };
    let caller = session.user.id.as_str();
    let snap = match snapshot(db, &found.team, caller, now).await {
        Ok(snap) => snap,
        Err(error) => return storage_error(error),
    };
    let owner = snap.members.iter().find(|member| member.role == "owner");
    let team = json!({ "id": found.team.id, "name": found.team.name, "role": found.role });
    let owner_view = match owner {
        Some(owner) => json!({ "userId": owner.user_id, "email": owner.email, "name": owner.name }),
        None => Value::Null,
    };
    let members: Vec<Value> = snap
        .members
        .iter()
        .map(|member| {
            let mut view = json!({
                "userId": member.user_id,
                "email": member.email,
                "name": member.name,
                "role": member.role,
            });
            view["limits"] = Value::Array(snap.pool_limits_of(caller, &member.user_id, now));
            view
        })
        .collect();
    let mut body = json!({
        "team": team,
        "owner": owner_view,
        "members": members,
        "shares": snap.share_views(caller, now),
        "limits": snap.limits_of(caller, now),
    });
    if found.is_owner() {
        let invites = match list_invites(db, &found.team.id).await {
            Ok(invites) => invites,
            Err(error) => return storage_error(error),
        };
        body["invites"] = Value::Array(
            invites
                .iter()
                .map(|invite| json!({ "id": invite.id, "email": invite.email, "expiresAt": invite.expires_at }))
                .collect(),
        );
    }
    ok(body)
}

async fn create(State(state): State<AppState>, mut req: Request) -> Response {
    let session = match session_of(&state, &mut req).await {
        Ok(session) => session,
        Err(response) => return response,
    };
    let body = json_body(req).await.unwrap_or_default();
    let name = body.get("name").and_then(Value::as_str).unwrap_or_default().trim().to_string();
    if name.is_empty() || name.chars().count() > 80 {
        return api_error(StatusCode::BAD_REQUEST, "Name your team");
    }
    match create_team(state.pool(), &session.user.id, &name, state.now_ms()).await {
        Err(error) => storage_error(error),
        Ok(None) => api_error(StatusCode::CONFLICT, "You already belong to a team"),
        Ok(Some(_)) => ok(json!({ "ok": true })),
    }
}

async fn disband(State(state): State<AppState>, mut req: Request) -> Response {
    let session = match session_of(&state, &mut req).await {
        Ok(session) => session,
        Err(response) => return response,
    };
    let team = match owned(state.pool(), &session.user.id).await {
        Ok(team) => team,
        Err(response) => return response,
    };
    match delete_team(state.pool(), &team.id).await {
        Err(error) => storage_error(error),
        Ok(()) => ok(json!({ "ok": true })),
    }
}

async fn invite(State(state): State<AppState>, mut req: Request) -> Response {
    let session = match session_of(&state, &mut req).await {
        Ok(session) => session,
        Err(response) => return response,
    };
    let team = match owned(state.pool(), &session.user.id).await {
        Ok(team) => team,
        Err(response) => return response,
    };
    let body = json_body(req).await.unwrap_or_default();
    let email = body.get("email").and_then(Value::as_str).unwrap_or_default().trim().to_lowercase();
    if email.is_empty() || !email.contains('@') || email.len() > 320 {
        return api_error(StatusCode::BAD_REQUEST, "Enter the invitee's Google account email");
    }
    match create_invite(state.pool(), &team.id, &email, state.now_ms()).await {
        Err(error) => storage_error(error),
        Ok(false) => api_error(StatusCode::CONFLICT, "That email is already invited or already on the team"),
        Ok(true) => ok(json!({ "ok": true })),
    }
}

/// The owner revokes an invitation; its recipient declines it.
async fn revoke(State(state): State<AppState>, Path(id): Path<String>, mut req: Request) -> Response {
    let session = match session_of(&state, &mut req).await {
        Ok(session) => session,
        Err(response) => return response,
    };
    let found = match membership(state.pool(), &session.user.id).await {
        Ok(found) => found,
        Err(error) => return storage_error(error),
    };
    let team_id = found.filter(|found| found.is_owner()).map(|found| found.team.id);
    let email = session.user.email.trim().to_lowercase();
    match delete_invite(state.pool(), &id, team_id.as_deref(), &email).await {
        Err(error) => storage_error(error),
        Ok(false) => api_error(StatusCode::NOT_FOUND, "Invitation not found"),
        Ok(true) => ok(json!({ "ok": true })),
    }
}

async fn join(State(state): State<AppState>, mut req: Request) -> Response {
    let session = match session_of(&state, &mut req).await {
        Ok(session) => session,
        Err(response) => return response,
    };
    let body = json_body(req).await.unwrap_or_default();
    let invite_id = body.get("inviteId").and_then(Value::as_str).unwrap_or_default().trim().to_string();
    if invite_id.is_empty() {
        return api_error(StatusCode::BAD_REQUEST, "Choose the invitation to accept");
    }
    match membership(state.pool(), &session.user.id).await {
        Err(error) => return storage_error(error),
        Ok(Some(_)) => return api_error(StatusCode::CONFLICT, "You already belong to a team"),
        Ok(None) => {}
    }
    match join_team(state.pool(), &session.user.id, &session.user.email, &invite_id, state.now_ms()).await {
        Err(error) => storage_error(error),
        Ok(JoinResult::Conflict) => api_error(StatusCode::CONFLICT, "You already belong to a team"),
        Ok(JoinResult::NotFound) => api_error(StatusCode::NOT_FOUND, "That invitation is not valid for this account"),
        Ok(JoinResult::Joined) => ok(json!({ "ok": true })),
    }
}

async fn remove(State(state): State<AppState>, Path(target): Path<String>, mut req: Request) -> Response {
    let session = match session_of(&state, &mut req).await {
        Ok(session) => session,
        Err(response) => return response,
    };
    let db = state.pool();
    let found = match member_of(db, &session.user.id).await {
        Ok(found) => found,
        Err(response) => return response,
    };
    if target != session.user.id && !found.is_owner() {
        return api_error(StatusCode::FORBIDDEN, OWNER_ONLY);
    }
    if target == found.team.owner_user_id {
        return api_error(StatusCode::BAD_REQUEST, "The owner cannot leave; delete the team instead");
    }
    let members = match list_members(db, &found.team.id).await {
        Ok(members) => members,
        Err(error) => return storage_error(error),
    };
    if !members.iter().any(|member| member.user_id == target) {
        return api_error(StatusCode::NOT_FOUND, "That member is not on this team");
    }
    match remove_member(db, &found.team.id, &target).await {
        Err(error) => storage_error(error),
        Ok(()) => ok(json!({ "ok": true })),
    }
}

/// Any member replaces the list of their own shares; everyone else's stay as they are.
async fn shares(State(state): State<AppState>, mut req: Request) -> Response {
    let session = match session_of(&state, &mut req).await {
        Ok(session) => session,
        Err(response) => return response,
    };
    let db = state.pool();
    let found = match member_of(db, &session.user.id).await {
        Ok(found) => found,
        Err(response) => return response,
    };
    let body = json_body(req).await.unwrap_or_default();
    let Some(account_ids) = string_list(body.get("accountIds")) else {
        return api_error(StatusCode::BAD_REQUEST, "Send the full list of your shared account ids");
    };
    let now = state.now_ms();
    match set_shares(db, &found.team.id, &session.user.id, &account_ids, now).await {
        Err(error) => storage_error(error),
        Ok(Some(ShareRejection::NotMember)) => api_error(StatusCode::NOT_FOUND, NO_TEAM),
        Ok(Some(ShareRejection::NotOwned)) => api_error(StatusCode::BAD_REQUEST, "You can only share accounts you own"),
        Ok(Some(ShareRejection::NotShareable)) => {
            api_error(StatusCode::BAD_REQUEST, "Only builtin accounts, custom endpoints and CLI providers can be shared")
        }
        Ok(Some(ShareRejection::Conflicts(conflicts))) => no_store(
            (
                StatusCode::CONFLICT,
                Json(json!({
                    "error": "Another member already shares a provider with that prefix. Nothing was saved.",
                    "conflicts": conflicts.iter().map(|conflict| json!({
                        "accountId": conflict.account_id,
                        "slug": conflict.slug,
                        "sharedBy": { "userId": conflict.shared_by_user_id, "label": conflict.shared_by_label },
                    })).collect::<Vec<_>>(),
                })),
            )
                .into_response(),
        ),
        Ok(None) => ok(json!({ "ok": true })),
    }
}

/// The share's sharer, after checking it is shared with the caller's team.
#[allow(clippy::result_large_err)]
async fn shared_account(db: &PgPool, team: &TeamRow, account_id: &str) -> Result<ShareRow, Response> {
    match list_shares(db, &team.id).await {
        Err(error) => Err(storage_error(error)),
        Ok(shares) => shares.into_iter().find(|share| share.account_id == account_id).ok_or_else(|| api_error(StatusCode::NOT_FOUND, NOT_SHARED)),
    }
}

/// The sharer withdraws a share, or the team owner removes it.
async fn unshare(State(state): State<AppState>, Path(account_id): Path<String>, mut req: Request) -> Response {
    let session = match session_of(&state, &mut req).await {
        Ok(session) => session,
        Err(response) => return response,
    };
    let db = state.pool();
    let found = match member_of(db, &session.user.id).await {
        Ok(found) => found,
        Err(response) => return response,
    };
    let share = match shared_account(db, &found.team, &account_id).await {
        Ok(share) => share,
        Err(response) => return response,
    };
    if share.sharer_user_id != session.user.id && !found.is_owner() {
        return api_error(StatusCode::FORBIDDEN, "Only the member who shared it or the team owner can remove it");
    }
    match withdraw_share(db, &found.team.id, &account_id).await {
        Err(error) => storage_error(error),
        Ok(false) => api_error(StatusCode::NOT_FOUND, NOT_SHARED),
        Ok(true) => ok(json!({ "ok": true })),
    }
}

/// The sharer turns their share on or off (docs/teams.md § Scope). The team owner cannot: Remove
/// is theirs, the switch is the sharer's.
async fn put_sharing(State(state): State<AppState>, Path(account_id): Path<String>, mut req: Request) -> Response {
    let session = match session_of(&state, &mut req).await {
        Ok(session) => session,
        Err(response) => return response,
    };
    let db = state.pool();
    let found = match member_of(db, &session.user.id).await {
        Ok(found) => found,
        Err(response) => return response,
    };
    let share = match shared_account(db, &found.team, &account_id).await {
        Ok(share) => share,
        Err(response) => return response,
    };
    if share.sharer_user_id != session.user.id {
        return api_error(StatusCode::FORBIDDEN, SHARER_ONLY);
    }
    let body = json_body(req).await.unwrap_or_default();
    let Some(on) = body.get("on").and_then(Value::as_bool) else {
        return api_error(StatusCode::BAD_REQUEST, "Say whether sharing is on");
    };
    let now = state.now_ms();
    match set_sharing(db, &found.team.id, &account_id, on, now).await {
        Err(error) => return storage_error(error),
        Ok(false) => return api_error(StatusCode::NOT_FOUND, NOT_SHARED),
        Ok(true) => {}
    }
    let snap = match snapshot(db, &found.team, &session.user.id, now).await {
        Ok(snap) => snap,
        Err(error) => return storage_error(error),
    };
    match snap.shares.iter().find(|share| share.account_id == account_id) {
        // Withdrawn between the write and this read.
        None => api_error(StatusCode::NOT_FOUND, NOT_SHARED),
        Some(share) => ok(json!({ "share": snap.share_view(share, &session.user.id, now) })),
    }
}

/// The sharer makes their share Public or Restricted (docs/teams.md § Limits "Access"). The team
/// owner cannot.
async fn put_access(State(state): State<AppState>, Path(account_id): Path<String>, mut req: Request) -> Response {
    let session = match session_of(&state, &mut req).await {
        Ok(session) => session,
        Err(response) => return response,
    };
    let db = state.pool();
    let found = match member_of(db, &session.user.id).await {
        Ok(found) => found,
        Err(response) => return response,
    };
    let share = match shared_account(db, &found.team, &account_id).await {
        Ok(share) => share,
        Err(response) => return response,
    };
    if share.sharer_user_id != session.user.id {
        return api_error(StatusCode::FORBIDDEN, SHARER_ONLY);
    }
    let body = json_body(req).await.unwrap_or_default();
    let public = match body.get("access").and_then(Value::as_str) {
        Some("public") => true,
        Some("restricted") => false,
        _ => return api_error(StatusCode::BAD_REQUEST, "Say whether the share is restricted or public"),
    };
    match set_access(db, &found.team.id, &account_id, public).await {
        Err(error) => return storage_error(error),
        Ok(false) => return api_error(StatusCode::NOT_FOUND, NOT_SHARED),
        Ok(true) => {}
    }
    let now = state.now_ms();
    let snap = match snapshot(db, &found.team, &session.user.id, now).await {
        Ok(snap) => snap,
        Err(error) => return storage_error(error),
    };
    match snap.shares.iter().find(|share| share.account_id == account_id) {
        None => api_error(StatusCode::NOT_FOUND, NOT_SHARED),
        Some(share) => ok(json!({ "share": snap.share_view(share, &session.user.id, now) })),
    }
}

/// The sharer replaces the caps on their own share.
async fn put_caps(State(state): State<AppState>, Path(account_id): Path<String>, mut req: Request) -> Response {
    let session = match session_of(&state, &mut req).await {
        Ok(session) => session,
        Err(response) => return response,
    };
    let db = state.pool();
    let found = match member_of(db, &session.user.id).await {
        Ok(found) => found,
        Err(response) => return response,
    };
    let share = match shared_account(db, &found.team, &account_id).await {
        Ok(share) => share,
        Err(response) => return response,
    };
    if share.sharer_user_id != session.user.id {
        return api_error(StatusCode::FORBIDDEN, SHARER_ONLY);
    }
    let body = json_body(req).await.unwrap_or_default();
    let Some(rows) = body.get("caps").and_then(Value::as_array) else {
        return api_error(StatusCode::BAD_REQUEST, "Send the full list of caps");
    };
    let scope = share_scope(&account_id);
    let mut parsed: Vec<LimitInput> = Vec::with_capacity(rows.len());
    for row in rows {
        // The server writes the scope: a cap names the share it bounds and nothing else.
        let Some(mut object) = row.as_object().cloned() else {
            return api_error(StatusCode::BAD_REQUEST, "A cap is not valid");
        };
        object.insert("scope".into(), Value::String(scope.clone()));
        let Some(cap) = parse_limit(&Value::Object(object)).filter(|cap| cap.kind != LimitKind::Unlimited) else {
            return api_error(StatusCode::BAD_REQUEST, "A cap is not valid");
        };
        if parsed.iter().any(|other| other.kind == cap.kind) {
            return api_error(StatusCode::BAD_REQUEST, "A share has at most one cap of each kind");
        }
        parsed.push(cap);
    }
    let expected = match expected_versions(&body) {
        Ok(expected) => expected,
        Err(response) => return response,
    };
    let now = state.now_ms();
    if let Err(error) = set_caps(db, &found.team.id, &session.user.id, &account_id, &parsed, now, &expected).await {
        return write_error(error);
    }
    let caps = match list_caps(db, &found.team.id).await {
        Ok(caps) => caps.into_iter().filter(|cap| cap.scope == scope).collect::<Vec<_>>(),
        Err(error) => return storage_error(error),
    };
    match limit_views(db, &found.team, &caps, now).await {
        Err(error) => storage_error(error),
        Ok(views) => ok(json!({ "caps": views })),
    }
}

async fn reset_cap(State(state): State<AppState>, Path((account_id, limit_id)): Path<(String, String)>, mut req: Request) -> Response {
    let session = match session_of(&state, &mut req).await {
        Ok(session) => session,
        Err(response) => return response,
    };
    let db = state.pool();
    let found = match member_of(db, &session.user.id).await {
        Ok(found) => found,
        Err(response) => return response,
    };
    let share = match shared_account(db, &found.team, &account_id).await {
        Ok(share) => share,
        Err(response) => return response,
    };
    if share.sharer_user_id != session.user.id {
        return api_error(StatusCode::FORBIDDEN, SHARER_ONLY);
    }
    let scope = share_scope(&account_id);
    let caps = match list_caps(db, &found.team.id).await {
        Ok(caps) => caps,
        Err(error) => return storage_error(error),
    };
    if !caps.iter().any(|cap| cap.id == limit_id && cap.scope == scope && cap.member_user_id == session.user.id) {
        return api_error(StatusCode::NOT_FOUND, "That cap does not exist");
    }
    let body = json_body(req).await.unwrap_or_default();
    let Some(revision) = body.get("revision").and_then(Value::as_i64).filter(|v| *v >= 0) else {
        return api_error(StatusCode::BAD_REQUEST, "Send the cap revision");
    };
    let now = state.now_ms();
    match reset_limit(db, &found.team.id, &session.user.id, &limit_id, revision as i32, now).await {
        Err(error) => return storage_error(error),
        Ok(false) => return api_error(StatusCode::CONFLICT, "Caps changed. Refresh and try again."),
        Ok(true) => {}
    }
    let caps = match list_caps(db, &found.team.id).await {
        Ok(caps) => caps.into_iter().filter(|cap| cap.id == limit_id).collect::<Vec<_>>(),
        Err(error) => return storage_error(error),
    };
    match limit_views(db, &found.team, &caps, now).await {
        Err(error) => storage_error(error),
        Ok(views) => ok(json!({ "cap": views.into_iter().next().unwrap_or(Value::Null) })),
    }
}

/// A sharer replaces one teammate's limits in their own pool (docs/teams.md § HTTP).
async fn put_limits(State(state): State<AppState>, Path(target): Path<String>, mut req: Request) -> Response {
    let session = match session_of(&state, &mut req).await {
        Ok(session) => session,
        Err(response) => return response,
    };
    let db = state.pool();
    let team = match member_of(db, &session.user.id).await {
        Ok(found) => found.team,
        Err(response) => return response,
    };
    let editor = session.user.id.as_str();
    if target == editor {
        return api_error(StatusCode::BAD_REQUEST, "Nobody limits themselves: your own accounts are always yours");
    }
    let body = json_body(req).await.unwrap_or_default();
    let Some(rows) = body.get("limits").and_then(Value::as_array) else {
        return api_error(StatusCode::BAD_REQUEST, "Send the full list of limit rows");
    };
    let mut parsed: Vec<LimitInput> = Vec::with_capacity(rows.len());
    for row in rows {
        let Some(limit) = parse_limit(row) else {
            return api_error(StatusCode::BAD_REQUEST, "A limit row is not valid");
        };
        match parse_scope(&limit.scope) {
            // A cap is its sharer's to write (docs/teams.md § Share caps).
            Some(LimitScope::Share(_)) => return api_error(StatusCode::BAD_REQUEST, "A cap is set by the member who shared the account"),
            // An endpoint is one account: it is limited through `account:` and `model:`.
            Some(LimitScope::PoolProvider { provider, .. }) if ProviderId::parse(&provider).is_none() => {
                return api_error(StatusCode::BAD_REQUEST, "A provider limit names a builtin provider");
            }
            // Only the pool's sharer writes its rows; `account:`/`model:` are checked against the
            // editor's current shares under the team lock.
            Some(scope) if scope.pool_sharer().is_some_and(|sharer| sharer != editor) => {
                return api_error(StatusCode::BAD_REQUEST, &SetLimitsError::ForeignScope.to_string());
            }
            _ => {}
        }
        if parsed.iter().any(|other| other.scope == limit.scope && other.kind == limit.kind) {
            return api_error(StatusCode::BAD_REQUEST, "Two limit rows share the same scope and kind");
        }
        parsed.push(limit);
    }
    let members = match list_members(db, &team.id).await {
        Ok(members) => members,
        Err(error) => return storage_error(error),
    };
    if !members.iter().any(|member| member.user_id == target) {
        return api_error(StatusCode::NOT_FOUND, "That member is not on this team");
    }
    let expected = match expected_versions(&body) {
        Ok(expected) => expected,
        Err(response) => return response,
    };
    if let Err(error) = set_limits(db, &team.id, editor, &target, &parsed, state.now_ms(), &expected).await {
        return write_error(error);
    }
    let rows = match pool_limits(db, &team.id, editor, &target).await {
        Ok(rows) => rows,
        Err(error) => return storage_error(error),
    };
    match limit_views(db, &team, &rows, state.now_ms()).await {
        Err(error) => storage_error(error),
        Ok(views) => ok(json!({ "limits": views })),
    }
}

/// A sharer resets one limit in their own pool.
async fn reset(State(state): State<AppState>, Path((target, limit_id)): Path<(String, String)>, mut req: Request) -> Response {
    let session = match session_of(&state, &mut req).await {
        Ok(session) => session,
        Err(response) => return response,
    };
    let db = state.pool();
    let team = match member_of(db, &session.user.id).await {
        Ok(found) => found.team,
        Err(response) => return response,
    };
    // Rows of the caller's own pool only: another pool's row reads as missing, and a cap is
    // reset through its own route.
    let rows = match pool_limits(db, &team.id, &session.user.id, &target).await {
        Ok(rows) => rows,
        Err(error) => return storage_error(error),
    };
    if !rows.iter().any(|row| row.id == limit_id) {
        return api_error(StatusCode::NOT_FOUND, "That limit does not exist");
    }
    let body = json_body(req).await.unwrap_or_default();
    let Some(revision) = body.get("revision").and_then(Value::as_i64).filter(|v| *v >= 0) else {
        return api_error(StatusCode::BAD_REQUEST, "Send the limit revision");
    };
    match reset_limit(db, &team.id, &target, &limit_id, revision as i32, state.now_ms()).await {
        Err(error) => return storage_error(error),
        Ok(false) => return api_error(StatusCode::CONFLICT, "Limits changed. Refresh and try again."),
        Ok(true) => {}
    }
    let rows = match pool_limits(db, &team.id, &session.user.id, &target).await {
        Ok(rows) => rows.into_iter().filter(|row| row.id == limit_id).collect::<Vec<_>>(),
        Err(error) => return storage_error(error),
    };
    match limit_views(db, &team, &rows, state.now_ms()).await {
        Err(error) => storage_error(error),
        Ok(views) => ok(json!({ "limit": views.into_iter().next().unwrap_or(Value::Null) })),
    }
}

#[derive(serde::Deserialize)]
struct UsageQuery {
    since: Option<String>,
}

/// Who used which shared account since an instant: the team owner reads every share, a
/// member the shares they are the sharer of.
async fn usage(State(state): State<AppState>, Query(query): Query<UsageQuery>, mut req: Request) -> Response {
    let session = match session_of(&state, &mut req).await {
        Ok(session) => session,
        Err(response) => return response,
    };
    let db = state.pool();
    let found = match member_of(db, &session.user.id).await {
        Ok(found) => found,
        Err(response) => return response,
    };
    let now = state.now_ms();
    let Some(since) = query.since.and_then(|value| value.parse::<i64>().ok()).filter(|since| *since >= now - USAGE_REACH_MS) else {
        return api_error(StatusCode::BAD_REQUEST, "Choose a start within the last 90 days");
    };
    let (members, shares, limits) =
        match tokio::try_join!(list_members(db, &found.team.id), list_shares(db, &found.team.id), list_limits(db, &found.team.id, None)) {
            Ok(triple) => triple,
            Err(error) => return storage_error(error),
        };
    let in_scope: Vec<&ShareRow> = shares.iter().filter(|share| found.is_owner() || share.sharer_user_id == session.user.id).collect();
    let account_ids: Vec<String> = in_scope.iter().map(|share| share.account_id.clone()).collect();
    // Each share reports only requests begun at or after both `since` and the moment it was
    // shared, and none begun while it was off, so the sharer's private use never reaches the
    // team.
    let bounds: Vec<String> = in_scope.iter().map(|share| kano_proxy_core::db::accounts::iso_from_ms(since.max(share.created_at))).collect();
    let rows = if account_ids.is_empty() {
        Vec::new()
    } else {
        let rows = sqlx::query(&format!(
            "SELECT m.user_id AS member_user_id, u.email AS member_email, u.name AS member_name,
                    l.account_id AS account_id, l.model AS model, COUNT(*) AS requests, COALESCE(SUM(l.cost), 0) AS spend
             FROM unnest($2::text[], $3::text[]) AS b(account_id, since)
             JOIN request_logs l ON l.account_id = b.account_id
                                AND l.created_at >= b.since AND COALESCE(l.started_at, l.created_at) >= b.since
             JOIN upstream_accounts a ON a.id = l.account_id
             JOIN cloud_team_members m ON m.user_id = l.user_id AND m.team_id = $1
             JOIN users u ON u.id = m.user_id
             WHERE {}
             GROUP BY m.user_id, u.email, u.name, l.account_id, l.model
             ORDER BY m.user_id, l.account_id, l.model",
            not_sharers_off_use("l")
        ))
        .bind(&found.team.id)
        .bind(&account_ids)
        .bind(&bounds)
        .fetch_all(db)
        .await;
        match rows {
            Ok(rows) => rows,
            Err(error) => return storage_error(error),
        }
    };
    let mut access = Map::new();
    for share in &in_scope {
        let users: Vec<Value> = members
            .iter()
            .filter(|member| may_use(share, &member.user_id, &limits))
            .map(|member| Value::String(member.user_id.clone()))
            .collect();
        access.insert(share.account_id.clone(), Value::Array(users));
    }
    ok(json!({
        "rows": rows.iter().map(|row| json!({
            "memberUserId": row.get::<String, _>("member_user_id"),
            "memberEmail": row.get::<String, _>("member_email"),
            "memberName": row.get::<Option<String>, _>("member_name"),
            "accountId": row.get::<Option<String>, _>("account_id"),
            "model": row.get::<String, _>("model"),
            "requests": row.get::<i64, _>("requests"),
            "spend": row.get::<f64, _>("spend"),
        })).collect::<Vec<_>>(),
        "access": access,
    }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::body::Body;
    use crate::teams::limits::LimitInterval;
    use crate::teams::windows::window_start;
    use crate::test_support::{test_pool, mock_state, seed_account, seed_named_user, skip_without_db, TEST_APP_URL};
    use axum::http::Method;
    use kano_proxy_core::auth::session::SessionUser;
    use tower::ServiceExt;

    /// The test session fixture: `x-test-user` names the signed-in user, which the guard then
    /// finds in the request extensions exactly as the core's session middleware would leave it.
    fn app(state: AppState) -> Router {
        let lookup = state.clone();
        team_routes()
            .layer(axum::middleware::from_fn(move |mut req: Request, next: axum::middleware::Next| {
                let lookup = lookup.clone();
                async move {
                    if let Some(id) = req.headers().get("x-test-user").and_then(|v| v.to_str().ok()).map(str::to_string) {
                        if let Ok(Some(user)) = kano_proxy_core::db::users::find_user_by_id(lookup.pool(), &id).await {
                            req.extensions_mut().insert(SessionUser { user });
                        }
                    }
                    next.run(req).await
                }
            }))
            .with_state(state)
    }

    async fn request(state: &AppState, method: &str, path: &str, user: Option<&str>, origin: Option<&str>, body: Option<Value>) -> (StatusCode, Value) {
        let mut builder = Request::builder().method(Method::from_bytes(method.as_bytes()).expect("method")).uri(path);
        if let Some(user) = user {
            builder = builder.header("x-test-user", user);
        }
        if let Some(origin) = origin {
            builder = builder.header("origin", origin);
        }
        let body = match body {
            Some(value) => Body::from(value.to_string()),
            None => Body::empty(),
        };
        let response = app(state.clone()).oneshot(builder.body(body).expect("request")).await.expect("response");
        let status = response.status();
        let bytes = response.into_body().collect().await.expect("body").to_bytes();
        (status, serde_json::from_slice(&bytes).unwrap_or(Value::Null))
    }

    async fn call(state: &AppState, method: &str, path: &str, user: &str, body: Option<Value>) -> (StatusCode, Value) {
        request(state, method, path, Some(user), Some(TEST_APP_URL), body).await
    }

    async fn fixture() -> Option<AppState> {
        let pool = test_pool().await?;
        seed_named_user(&pool, "owner", "owner@example.test", Some("Owner")).await;
        seed_named_user(&pool, "member", "member@example.test", Some("Member")).await;
        seed_named_user(&pool, "outsider", "outsider@example.test", Some("Outsider")).await;
        for (id, user, provider, label) in [
            ("acct_1", "owner", "claude-code", "One"),
            ("acct_2", "owner", "claude-code", "Two"),
            ("acct_cli", "owner", "my-slug", "Custom"),
            ("acct_theirs", "outsider", "claude-code", "Theirs"),
        ] {
            seed_account(&pool, id, user, provider, label, 0, "2026-01-01T00:00:00.000Z").await;
        }
        let (state, _transport) = mock_state(pool);
        Some(state)
    }

    /// The owner's pending invitation to `email`, as `GET /api/team` lists it.
    async fn pending_invite(state: &AppState, email: &str) -> Value {
        let (_, view) = call(state, "GET", "/api/team", "owner", None).await;
        view["invites"].as_array().expect("invites").iter().find(|i| i["email"] == email).cloned().unwrap_or_else(|| panic!("no invite for {email}"))
    }

    /// The owner invites `email`; answers the new invitation's id.
    async fn invite(state: &AppState, email: &str) -> String {
        let (status, body) = call(state, "POST", "/api/team/invites", "owner", Some(json!({ "email": email }))).await;
        assert_eq!((status, body), (StatusCode::OK, json!({ "ok": true })));
        pending_invite(state, &email.to_lowercase()).await["id"].as_str().expect("invite id").to_string()
    }

    /// Owner creates a team, invites `member` and accepts on their behalf.
    async fn team_with_member(state: &AppState) -> String {
        call(state, "POST", "/api/team", "owner", Some(json!({ "name": "Kano" }))).await;
        let id = invite(state, "Member@Example.test").await;
        call(state, "POST", "/api/team/join", "member", Some(json!({ "inviteId": id }))).await;
        id
    }

    /// `user` accepts an invitation from the owner of the team `team_with_member` made.
    async fn joins(state: &AppState, user: &str) {
        let id = invite(state, &format!("{user}@example.test")).await;
        assert_eq!(call(state, "POST", "/api/team/join", user, Some(json!({ "inviteId": id }))).await.0, StatusCode::OK);
    }

    fn share<'a>(view: &'a Value, account: &str) -> &'a Value {
        view["shares"].as_array().expect("shares").iter().find(|s| s["accountId"] == account).unwrap_or_else(|| panic!("no share {account}"))
    }

    /// The account ids of the team's shares, as `user` reads them on `GET /api/team`.
    async fn shared_ids(state: &AppState, user: &str) -> Vec<String> {
        let (_, view) = call(state, "GET", "/api/team", user, None).await;
        let mut ids: Vec<String> = view["shares"].as_array().expect("shares").iter().map(|s| s["accountId"].as_str().expect("id").to_string()).collect();
        ids.sort();
        ids
    }

    #[tokio::test]
    async fn lets_the_sharer_or_the_team_owner_remove_a_share_and_nobody_else() {
        let Some(state) = fixture().await else { return skip_without_db() };
        team_with_member(&state).await;
        joins(&state, "outsider").await;
        seed_account(state.pool(), "acct_m", "member", "codex", "Member's", 0, "2026-01-01T00:00:00.000Z").await;
        call(&state, "PUT", "/api/team/shares", "owner", Some(json!({ "accountIds": ["acct_1"] }))).await;
        assert_eq!(call(&state, "PUT", "/api/team/shares", "member", Some(json!({ "accountIds": ["acct_m"] }))).await.0, StatusCode::OK);
        // The owner's share is untouched by the member's write.
        assert_eq!(shared_ids(&state, "owner").await, ["acct_1", "acct_m"]);
        assert_eq!(call(&state, "DELETE", "/api/team/shares/acct_m", "outsider", None).await.0, StatusCode::FORBIDDEN);
        assert_eq!(call(&state, "DELETE", "/api/team/shares/acct_1", "member", None).await.0, StatusCode::FORBIDDEN);
        assert_eq!(call(&state, "DELETE", "/api/team/shares/acct_2", "owner", None).await.0, StatusCode::NOT_FOUND);
        assert_eq!(call(&state, "DELETE", "/api/team/shares/acct_m", "member", None).await.0, StatusCode::OK);
        call(&state, "PUT", "/api/team/shares", "member", Some(json!({ "accountIds": ["acct_m"] }))).await;
        assert_eq!(call(&state, "DELETE", "/api/team/shares/acct_m", "owner", None).await.0, StatusCode::OK);
        assert_eq!(shared_ids(&state, "owner").await, ["acct_1"]);
        // A member who leaves takes their shares with them.
        call(&state, "PUT", "/api/team/shares", "member", Some(json!({ "accountIds": ["acct_m"] }))).await;
        assert_eq!(call(&state, "DELETE", "/api/team/members/member", "member", None).await.0, StatusCode::OK);
        assert_eq!(shared_ids(&state, "owner").await, ["acct_1"]);
        let rows: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM cloud_team_shares").fetch_one(state.pool()).await.expect("count");
        assert_eq!(rows, 1);
    }

    #[tokio::test]
    async fn answers_a_second_share_of_a_prefix_with_409_and_the_conflicts() {
        let Some(state) = fixture().await else { return skip_without_db() };
        team_with_member(&state).await;
        crate::test_support::seed_endpoint(state.pool(), "acct_gw", "owner", "gw", "Owner gateway").await;
        crate::test_support::seed_endpoint(state.pool(), "acct_member_gw", "member", "gw", "Member gateway").await;
        crate::test_support::seed_cli_provider(state.pool(), "acct_local", "member", "local").await;
        seed_account(state.pool(), "acct_m", "member", "codex", "Member's", 0, "2026-01-01T00:00:00.000Z").await;
        assert_eq!(call(&state, "PUT", "/api/team/shares", "owner", Some(json!({ "accountIds": ["acct_gw"] }))).await.0, StatusCode::OK);
        let (status, refused) = call(&state, "PUT", "/api/team/shares", "member", Some(json!({ "accountIds": ["acct_m", "acct_member_gw"] }))).await;
        assert_eq!(status, StatusCode::CONFLICT);
        assert!(refused["error"].is_string());
        assert_eq!(refused["conflicts"], json!([{ "accountId": "acct_member_gw", "slug": "gw", "sharedBy": { "userId": "owner", "label": "Owner" } }]));
        let (_, view) = call(&state, "GET", "/api/team", "owner", None).await;
        assert_eq!(view["shares"].as_array().expect("shares").len(), 1, "nothing of the refused write was saved");
        // A CLI provider shares like an endpoint and reads as `cli` (docs/teams.md § HTTP).
        assert_eq!(call(&state, "PUT", "/api/team/shares", "member", Some(json!({ "accountIds": ["acct_local"] }))).await.0, StatusCode::OK);
        let (_, view) = call(&state, "GET", "/api/team", "owner", None).await;
        let local = view["shares"].as_array().expect("shares").iter().find(|s| s["accountId"] == "acct_local").expect("cli share").clone();
        assert_eq!((local["kind"].as_str(), local["provider"].as_str(), local["label"].as_str()), (Some("cli"), Some("local"), Some("local")));
    }

    #[tokio::test]
    async fn lets_only_the_sharer_write_and_reset_caps() {
        let Some(state) = fixture().await else { return skip_without_db() };
        team_with_member(&state).await;
        joins(&state, "outsider").await;
        seed_account(state.pool(), "acct_m", "member", "codex", "Member's", 0, "2026-01-01T00:00:00.000Z").await;
        call(&state, "PUT", "/api/team/shares", "member", Some(json!({ "accountIds": ["acct_m"] }))).await;
        let path = "/api/team/shares/acct_m/caps";
        let caps = json!({ "expectedLimits": [], "caps": [
            { "kind": "requests", "interval": "daily", "ceiling": 2 },
            { "kind": "usd", "interval": "weekly", "ceiling": 5 }
        ] });
        assert_eq!(call(&state, "PUT", path, "owner", Some(caps.clone())).await.0, StatusCode::FORBIDDEN);
        assert_eq!(call(&state, "PUT", path, "outsider", Some(caps.clone())).await.0, StatusCode::FORBIDDEN);
        assert_eq!(call(&state, "PUT", "/api/team/shares/acct_1/caps", "owner", Some(caps.clone())).await.0, StatusCode::NOT_FOUND);
        for bad in [
            json!({ "expectedLimits": [], "caps": [{ "kind": "unlimited", "interval": "total", "ceiling": 0 }] }),
            json!({ "expectedLimits": [], "caps": [{ "kind": "requests", "interval": "daily", "ceiling": 1 }, { "kind": "requests", "interval": "weekly", "ceiling": 2 }] }),
            json!({ "caps": "all" }),
        ] {
            assert_eq!(call(&state, "PUT", path, "member", Some(bad)).await.0, StatusCode::BAD_REQUEST);
        }
        // The server writes the scope, whatever the body says.
        let spoofed = json!({ "expectedLimits": [], "caps": [{ "scope": "team", "kind": "requests", "interval": "daily", "ceiling": 2 }] });
        let (status, saved) = call(&state, "PUT", path, "member", Some(spoofed)).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(saved["caps"][0]["scope"], "share:acct_m");
        let expected: Vec<Value> = saved["caps"].as_array().expect("caps").iter().map(|c| json!({ "id": c["id"], "revision": c["revision"] })).collect();
        // A list write that ignores the caps it would replace is stale.
        assert_eq!(call(&state, "PUT", path, "member", Some(caps.clone())).await.0, StatusCode::CONFLICT);
        let mut body = caps.clone();
        body["expectedLimits"] = json!(expected);
        body["caps"][0]["id"] = saved["caps"][0]["id"].clone();
        body["caps"][0]["revision"] = saved["caps"][0]["revision"].clone();
        let (status, both) = call(&state, "PUT", path, "member", Some(body)).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(both["caps"].as_array().expect("caps").len(), 2);
        let requests_cap = both["caps"].as_array().expect("caps").iter().find(|c| c["kind"] == "requests").expect("requests cap");
        assert_eq!(requests_cap["id"], saved["caps"][0]["id"]);
        let id = requests_cap["id"].as_str().expect("id");
        let revision = requests_cap["revision"].as_i64().expect("revision");

        let reset = format!("/api/team/shares/acct_m/caps/{id}/reset");
        assert_eq!(call(&state, "POST", &reset, "owner", Some(json!({ "revision": revision }))).await.0, StatusCode::FORBIDDEN);
        assert_eq!(call(&state, "POST", "/api/team/shares/acct_m/caps/nope/reset", "member", Some(json!({ "revision": revision }))).await.0, StatusCode::NOT_FOUND);
        let (status, done) = call(&state, "POST", &reset, "member", Some(json!({ "revision": revision }))).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(done["cap"]["revision"], json!(revision + 1));
        assert_eq!(call(&state, "POST", &reset, "member", Some(json!({ "revision": revision }))).await.0, StatusCode::CONFLICT);
        // Neither a limit editor nor its reset reaches a cap.
        assert_eq!(call(&state, "POST", &format!("/api/team/members/member/limits/{id}/reset"), "owner", Some(json!({ "revision": revision + 1 }))).await.0, StatusCode::NOT_FOUND);
        let (_, owner_view) = call(&state, "GET", "/api/team", "owner", None).await;
        let member = owner_view["members"].as_array().expect("members").iter().find(|m| m["userId"] == "member").expect("member");
        assert_eq!(member["limits"], json!([]));
        assert_eq!(call(&state, "PUT", "/api/team/members/member/limits", "owner", Some(json!({ "expectedLimits": [], "limits": [{ "scope": "share:acct_m", "kind": "requests", "interval": "daily", "ceiling": 1 }] }))).await.0, StatusCode::BAD_REQUEST);
        assert_eq!(call(&state, "PUT", "/api/team/members/member/limits", "owner", Some(json!({ "expectedLimits": [], "limits": [{ "scope": "provider:my-slug", "kind": "requests", "interval": "daily", "ceiling": 1 }] }))).await.0, StatusCode::BAD_REQUEST);
        // The team owner reads every share's caps; a teammate the share is hidden from reads none.
        let (_, view) = call(&state, "GET", "/api/team", "owner", None).await;
        assert_eq!(share(&view, "acct_m")["caps"].as_array().expect("caps").len(), 2);
        assert!(shared_ids(&state, "outsider").await.is_empty());
    }

    #[tokio::test]
    async fn lets_only_the_sharer_switch_a_share_and_keeps_its_off_time_out_of_usage() {
        let Some(state) = fixture().await else { return skip_without_db() };
        let db = state.pool().clone();
        team_with_member(&state).await;
        seed_account(&db, "acct_m", "member", "codex", "Member's", 0, "2026-01-01T00:00:00.000Z").await;
        call(&state, "PUT", "/api/team/shares", "member", Some(json!({ "accountIds": ["acct_m"] }))).await;
        call(&state, "PUT", "/api/team/shares/acct_m/caps", "member", Some(json!({ "expectedLimits": [], "caps": [{ "kind": "requests", "interval": "daily", "ceiling": 2 }] }))).await;
        let path = "/api/team/shares/acct_m/sharing";
        let off = json!({ "on": false });
        // The team owner removes shares and sets limits; the switch is the sharer's alone.
        assert_eq!(call(&state, "PUT", path, "owner", Some(off.clone())).await.0, StatusCode::FORBIDDEN);
        assert_eq!(call(&state, "PUT", path, "outsider", Some(off.clone())).await.0, StatusCode::NOT_FOUND);
        assert_eq!(call(&state, "PUT", "/api/team/shares/acct_2/sharing", "owner", Some(off.clone())).await.0, StatusCode::NOT_FOUND);
        for bad in [json!({}), json!({ "on": "no" })] {
            assert_eq!(call(&state, "PUT", path, "member", Some(bad)).await.0, StatusCode::BAD_REQUEST);
        }

        let (status, answer) = call(&state, "PUT", path, "member", Some(off.clone())).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!((&answer["share"]["on"], &answer["share"]["status"]), (&json!(false), &json!("sharing_off")));
        let off_since = answer["share"]["offSince"].as_i64().expect("offSince");
        // Turning it off again keeps the first instant.
        sqlx::query("UPDATE cloud_team_share_off_periods SET off_at = off_at - 5000").execute(&db).await.expect("age");
        let (_, again) = call(&state, "PUT", path, "member", Some(off)).await;
        assert_eq!(again["share"]["offSince"], json!(off_since - 5000));
        // Everyone reads it off, and its caps survive.
        let (_, owner_view) = call(&state, "GET", "/api/team", "owner", None).await;
        let seen = share(&owner_view, "acct_m");
        assert_eq!((&seen["status"], &seen["on"], &seen["offSince"]), (&json!("sharing_off"), &json!(false), &json!(off_since - 5000)));
        assert_eq!(seen["caps"].as_array().expect("caps").len(), 1);
        // Saving the share list again keeps a kept share's state.
        assert_eq!(call(&state, "PUT", "/api/team/shares", "member", Some(json!({ "accountIds": ["acct_m"] }))).await.0, StatusCode::OK);
        let (_, owner_view) = call(&state, "GET", "/api/team", "owner", None).await;
        assert_eq!(share(&owner_view, "acct_m")["offSince"], json!(off_since - 5000));

        let (status, back) = call(&state, "PUT", path, "member", Some(json!({ "on": true }))).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!((&back["share"]["on"], &back["share"]["offSince"], &back["share"]["status"]), (&json!(true), &Value::Null, &json!("active")));
        assert_eq!(call(&state, "PUT", path, "member", Some(json!({ "on": true }))).await.0, StatusCode::OK);
        let periods: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM cloud_team_share_off_periods WHERE on_at IS NOT NULL").fetch_one(&db).await.expect("count");
        assert_eq!(periods, 1, "one closed period, and turning on twice opened nothing");
        // An off write that read a later clock but took the team row first: turning on still
        // closes its period, never before it began.
        let later = state.now_ms() + 60_000;
        sqlx::query("INSERT INTO cloud_team_share_off_periods (account_id, off_at) VALUES ('acct_m', $1)").bind(later).execute(&db).await.expect("racing off");
        assert_eq!(call(&state, "PUT", path, "member", Some(json!({ "on": true }))).await.0, StatusCode::OK);
        let closed_at: i64 = sqlx::query_scalar("SELECT on_at FROM cloud_team_share_off_periods WHERE off_at = $1").bind(later).fetch_one(&db).await.expect("closed");
        assert_eq!(closed_at, later);
        sqlx::query("DELETE FROM cloud_team_share_off_periods WHERE off_at = $1").bind(later).execute(&db).await.expect("tidy");

        // Usage leaves out the sharer's own use while it was off, and access names only the sharer then.
        let now = state.now_ms();
        sqlx::query("UPDATE cloud_team_share_off_periods SET off_at = $1, on_at = $2").bind(now - 60_000).bind(now - 30_000).execute(&db).await.expect("period");
        for (id, user, at) in [("l_before", "owner", now - 90_000), ("l_off", "member", now - 45_000), ("l_off_owner", "owner", now - 40_000), ("l_after", "owner", now - 10_000)] {
            sqlx::query(
                "INSERT INTO request_logs (id, user_id, provider, model, account_id, status_code, latency_ms, cost, created_at)
                 VALUES ($1, $2, 'codex', 'codex/gpt-5', 'acct_m', 200, 1, 1, $3)",
            )
            .bind(id)
            .bind(user)
            .bind(kano_proxy_core::db::accounts::iso_from_ms(at))
            .execute(&db)
            .await
            .expect("log");
        }
        sqlx::query("UPDATE cloud_team_shares SET created_at = $1").bind(now - 120_000).execute(&db).await.expect("shared earlier");
        let since = now - 86_400_000;
        let (_, usage) = call(&state, "GET", &format!("/api/team/usage?since={since}"), "owner", None).await;
        let counted: Vec<(String, i64)> = usage["rows"]
            .as_array()
            .expect("rows")
            .iter()
            .map(|row| (row["memberUserId"].as_str().expect("user").to_string(), row["requests"].as_i64().expect("requests")))
            .collect();
        // The sharer's own request inside the off period is private. A teammate's there can only be
        // one admitted just before the switch committed, and it is the team's.
        assert_eq!(counted, [("owner".to_string(), 3)], "every owner request, and none of the sharer's begun while off");
        sqlx::query("UPDATE cloud_team_share_off_periods SET on_at = NULL").execute(&db).await.expect("off again");
        let (_, usage) = call(&state, "GET", &format!("/api/team/usage?since={since}"), "member", None).await;
        assert_eq!(usage["access"], json!({ "acct_m": ["member"] }));
        // Withdrawing an off share takes its periods with it.
        assert_eq!(call(&state, "DELETE", "/api/team/shares/acct_m", "member", None).await.0, StatusCode::OK);
        let left: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM cloud_team_share_off_periods").fetch_one(&db).await.expect("count");
        assert_eq!(left, 0);
    }

    #[tokio::test]
    async fn reports_each_share_as_the_caller_may_use_it() {
        let Some(state) = fixture().await else { return skip_without_db() };
        let db = state.pool().clone();
        team_with_member(&state).await;
        joins(&state, "outsider").await;
        crate::test_support::seed_endpoint(&db, "acct_gw", "owner", "gw", "Owner gateway").await;
        // The member owns a provider with the same slug, unshared: it shadows the owner's.
        crate::test_support::seed_endpoint(&db, "acct_member_gw", "member", "gw", "Member gateway").await;
        crate::test_support::seed_endpoint(&db, "acct_tie", "owner", "tie", "Owner second gateway").await;
        crate::test_support::seed_endpoint(&db, "acct_other", "outsider", "other", "Outsider gateway").await;
        seed_account(&db, "acct_m", "member", "codex", "Member's", 0, "2026-01-01T00:00:00.000Z").await;
        call(&state, "PUT", "/api/team/shares", "owner", Some(json!({ "accountIds": ["acct_1", "acct_2", "acct_gw", "acct_tie"] }))).await;
        call(&state, "PUT", "/api/team/shares", "member", Some(json!({ "accountIds": ["acct_m"] }))).await;
        call(&state, "PUT", "/api/team/shares", "outsider", Some(json!({ "accountIds": ["acct_other"] }))).await;
        // The outsider renames onto the owner's `tie` prefix: neither share resolves.
        let rename = |slug: &'static str| {
            let db = db.clone();
            async move {
                sqlx::query("UPDATE upstream_accounts SET provider = $1 WHERE id = 'acct_other'").bind(slug).execute(&db).await.expect("rename");
                sqlx::query("UPDATE custom_providers SET slug = $1 WHERE id = 'cp_acct_other'").bind(slug).execute(&db).await.expect("rename");
            }
        };
        rename("tie").await;
        // The member's whole-account row is used up; a full cap on the member's share.
        call(&state, "PUT", "/api/team/members/member/limits", "owner", Some(json!({ "expectedLimits": [], "limits": [
            { "scope": "account:acct_1", "kind": "requests", "interval": "daily", "ceiling": 0 },
            { "scope": "model:acct_2/claude-opus-4", "kind": "requests", "interval": "daily", "ceiling": 0 },
            { "scope": "pool:owner", "kind": "unlimited", "interval": "total", "ceiling": 0 }
        ] }))).await;
        // The member lets the team owner use their share; the outsider gives nobody a row.
        let (granted, _) = call(&state, "PUT", "/api/team/members/owner/limits", "member", Some(json!({ "expectedLimits": [], "limits": [
            { "scope": "pool:member", "kind": "unlimited", "interval": "total", "ceiling": 0 }
        ] }))).await;
        assert_eq!(granted, StatusCode::OK);
        let (_, capped) = call(&state, "PUT", "/api/team/shares/acct_m/caps", "member", Some(json!({ "expectedLimits": [], "caps": [{ "kind": "requests", "interval": "weekly", "ceiling": 0 }] }))).await;
        let cap_reset = capped["caps"][0]["nextResetAt"].clone();

        let (_, member) = call(&state, "GET", "/api/team", "member", None).await;
        let (_, owner) = call(&state, "GET", "/api/team", "owner", None).await;
        let (_, outsider) = call(&state, "GET", "/api/team", "outsider", None).await;
        let status = |view: &Value, account: &str| share(view, account)["status"].as_str().expect("status").to_string();
        let one = share(&member, "acct_1");
        assert_eq!((one["status"].as_str(), one["statusResetAt"].is_i64()), (Some("limit_reached"), true));
        // A model row that is used up closes one model, not the account.
        assert_eq!(status(&member, "acct_2"), "active");
        assert_eq!(status(&member, "acct_gw"), "shadowed");
        // A tie reads `prefix_taken` on both shares, for everyone who sees them, the sharers
        // included; the team owner sees every share.
        assert_eq!((status(&owner, "acct_tie"), status(&owner, "acct_other")), ("prefix_taken".to_string(), "prefix_taken".to_string()));
        assert_eq!(status(&member, "acct_tie"), "prefix_taken");
        assert_eq!(status(&outsider, "acct_other"), "prefix_taken");
        // The sharer's own share is theirs, whatever the cap.
        assert_eq!(status(&member, "acct_m"), "active");
        assert_eq!(status(&owner, "acct_m"), "cap_reached");
        assert_eq!(share(&owner, "acct_m")["statusResetAt"], cap_reset);
        assert_eq!(status(&owner, "acct_1"), "active");
        // A Restricted share nothing of theirs covers is hidden from a teammate, and reads
        // `no_access` to the team owner, who sees it to administer it.
        let mut hidden = shared_ids(&state, "outsider").await;
        hidden.sort();
        assert_eq!(hidden, ["acct_other"]);
        assert_eq!(shared_ids(&state, "member").await, ["acct_1", "acct_2", "acct_gw", "acct_m", "acct_tie"]);
        sqlx::query("DELETE FROM cloud_team_limits WHERE member_user_id = 'owner'").execute(&db).await.expect("drop the grant");
        let (_, owner_now) = call(&state, "GET", "/api/team", "owner", None).await;
        assert_eq!(status(&owner_now, "acct_m"), "no_access");
        assert_eq!(share(&owner_now, "acct_m")["access"], "restricted");

        let gw = share(&owner, "acct_gw");
        assert_eq!((gw["kind"].as_str(), gw["label"].as_str()), (Some("endpoint"), Some("Owner gateway")));
        assert_eq!(gw["shadowedFor"], json!(["member"]));
        assert_eq!(gw["sharedBy"], json!({ "userId": "owner", "label": "Owner" }));
        let m = share(&member, "acct_m");
        assert_eq!((m["kind"].as_str(), m["mine"].as_bool()), (Some("account"), Some(true)));
        assert_eq!(m["caps"][0]["scope"], "share:acct_m");
        // `limitCount` counts the account/model limits a withdrawal drops: the sharer and the
        // team owner read it, `shadowedFor` is the owner's alone.
        assert_eq!(share(&owner, "acct_1")["limitCount"], json!(1));
        assert_eq!(share(&owner, "acct_2")["limitCount"], json!(1));
        assert_eq!(share(&member, "acct_m")["limitCount"], json!(0));
        assert!(share(&member, "acct_1")["limitCount"].is_null());
        assert!(share(&member, "acct_gw")["shadowedFor"].is_null());
        assert_eq!(share(&outsider, "acct_other")["mine"], json!(true));

        // Nobody but its sharer may use a tied share; renaming away restores the other.
        let since = state.now_ms() - 1000;
        let access = |slug: &'static str| {
            let state = state.clone();
            async move {
                rename(slug).await;
                call(&state, "GET", &format!("/api/team/usage?since={since}"), "owner", None).await.1["access"].clone()
            }
        };
        let tied = access("tie").await;
        assert_eq!((&tied["acct_tie"], &tied["acct_other"]), (&json!(["owner"]), &json!(["outsider"])));
        let untied = access("other").await;
        assert_eq!((&untied["acct_tie"], &untied["acct_other"]), (&json!(["owner", "member"]), &json!(["outsider"])));
        let (_, owner) = call(&state, "GET", "/api/team", "owner", None).await;
        assert_eq!((status(&owner, "acct_tie"), status(&owner, "acct_other")), ("active".to_string(), "no_access".to_string()));
    }

    #[tokio::test]
    async fn requires_a_session_and_a_same_origin_mutation() {
        let Some(state) = fixture().await else { return skip_without_db() };
        let (status, body) = request(&state, "GET", "/api/team", None, None, None).await;
        assert_eq!(status, StatusCode::UNAUTHORIZED);
        assert_eq!(body["error"], "Sign in to manage your team");
        let (status, _) = request(&state, "POST", "/api/team", Some("owner"), Some("https://evil.example"), None).await;
        assert_eq!(status, StatusCode::FORBIDDEN);
    }

    #[tokio::test]
    async fn gives_one_team_per_user_and_conflicts_the_second() {
        let Some(state) = fixture().await else { return skip_without_db() };
        let (_, body) = call(&state, "GET", "/api/team", "owner", None).await;
        assert_eq!(body, json!({ "team": Value::Null, "invitations": [] }));
        assert_eq!(call(&state, "POST", "/api/team", "owner", Some(json!({ "name": "Kano" }))).await.0, StatusCode::OK);
        assert_eq!(call(&state, "POST", "/api/team", "owner", Some(json!({ "name": "Kano again" }))).await.0, StatusCode::CONFLICT);
        assert_eq!(call(&state, "POST", "/api/team", "outsider", Some(json!({ "name": "  " }))).await.0, StatusCode::BAD_REQUEST);
    }

    #[tokio::test]
    async fn shows_the_invitation_to_the_invited_account_and_lets_them_accept_it() {
        let Some(state) = fixture().await else { return skip_without_db() };
        call(&state, "POST", "/api/team", "owner", Some(json!({ "name": "Kano" }))).await;
        let id = invite(&state, "Member@Example.test").await;
        // Stored lowercased, for 30 days, and nothing token-shaped is stored.
        let sent = pending_invite(&state, "member@example.test").await;
        // Only the invited email sees it.
        assert_eq!(call(&state, "GET", "/api/team", "outsider", None).await.1, json!({ "team": Value::Null, "invitations": [] }));
        let (_, pending) = call(&state, "GET", "/api/team", "member", None).await;
        assert_eq!(pending["invitations"][0]["teamName"], "Kano");
        assert_eq!(sent["expiresAt"].as_i64().expect("expires") - pending["invitations"][0]["createdAt"].as_i64().expect("created"), 30 * 86_400_000);
        assert_eq!(pending["invitations"][0]["ownerLabel"], "Owner");
        // Another account cannot accept it, and an unknown id is a 404.
        assert_eq!(call(&state, "POST", "/api/team/join", "outsider", Some(json!({ "inviteId": id }))).await.0, StatusCode::NOT_FOUND);
        assert_eq!(call(&state, "POST", "/api/team/join", "member", Some(json!({ "inviteId": "nope" }))).await.0, StatusCode::NOT_FOUND);
        assert_eq!(call(&state, "POST", "/api/team/join", "member", Some(json!({ "inviteId": id }))).await.0, StatusCode::OK);
        assert_eq!(call(&state, "GET", "/api/team", "member", None).await.1["team"]["role"], "member");
        // An accepted invitation is neither offered again nor listed as pending.
        assert_eq!(call(&state, "GET", "/api/team", "owner", None).await.1["invites"], json!([]));
        assert_eq!(call(&state, "POST", "/api/team/join", "member", Some(json!({ "inviteId": id }))).await.0, StatusCode::CONFLICT);
        // A duplicate invitation, and one addressed to a member, are conflicts.
        assert_eq!(call(&state, "POST", "/api/team/invites", "owner", Some(json!({ "email": "member@example.test" }))).await.0, StatusCode::CONFLICT);
        assert_eq!(call(&state, "POST", "/api/team/invites", "owner", Some(json!({ "email": "owner@example.test" }))).await.0, StatusCode::CONFLICT);
        assert_eq!(call(&state, "POST", "/api/team/invites", "owner", Some(json!({ "email": "outsider@example.test" }))).await.0, StatusCode::OK);
        assert_eq!(call(&state, "POST", "/api/team/invites", "owner", Some(json!({ "email": "Outsider@example.test" }))).await.0, StatusCode::CONFLICT);
        assert_eq!(call(&state, "POST", "/api/team/invites", "owner", Some(json!({ "email": "nope" }))).await.0, StatusCode::BAD_REQUEST);
    }

    #[tokio::test]
    async fn lets_the_invitee_decline_and_the_owner_revoke_and_nobody_else() {
        let Some(state) = fixture().await else { return skip_without_db() };
        call(&state, "POST", "/api/team", "owner", Some(json!({ "name": "Kano" }))).await;
        let id = invite(&state, "member@example.test").await;
        assert_eq!(call(&state, "DELETE", &format!("/api/team/invites/{id}"), "outsider", None).await.0, StatusCode::NOT_FOUND);
        assert_eq!(call(&state, "DELETE", &format!("/api/team/invites/{id}"), "member", None).await.0, StatusCode::OK);
        assert_eq!(call(&state, "GET", "/api/team", "member", None).await.1, json!({ "team": Value::Null, "invitations": [] }));
        assert_eq!(call(&state, "POST", "/api/team/join", "member", Some(json!({ "inviteId": id }))).await.0, StatusCode::NOT_FOUND);
        let id = invite(&state, "member@example.test").await;
        assert_eq!(call(&state, "DELETE", &format!("/api/team/invites/{id}"), "owner", None).await.0, StatusCode::OK);
        assert_eq!(call(&state, "DELETE", &format!("/api/team/invites/{id}"), "owner", None).await.0, StatusCode::NOT_FOUND);
    }

    #[tokio::test]
    async fn hides_an_expired_invitation_and_lets_the_owner_send_a_fresh_one() {
        let Some(state) = fixture().await else { return skip_without_db() };
        call(&state, "POST", "/api/team", "owner", Some(json!({ "name": "Kano" }))).await;
        let id = invite(&state, "member@example.test").await;
        sqlx::query("UPDATE cloud_team_invites SET expires_at = $1").bind(state.now_ms() - 1).execute(state.pool()).await.expect("expire");
        assert_eq!(call(&state, "GET", "/api/team", "member", None).await.1, json!({ "team": Value::Null, "invitations": [] }));
        assert_eq!(call(&state, "POST", "/api/team/join", "member", Some(json!({ "inviteId": id }))).await.0, StatusCode::NOT_FOUND);
        // UNIQUE(team_id, email) holds one row per invitee, so re-inviting replaces it.
        let fresh = invite(&state, "member@example.test").await;
        assert_ne!(fresh, id);
        let count: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM cloud_team_invites").fetch_one(state.pool()).await.expect("count");
        assert_eq!(count, 1);
        assert_eq!(call(&state, "POST", "/api/team/join", "member", Some(json!({ "inviteId": fresh }))).await.0, StatusCode::OK);
    }

    #[tokio::test]
    async fn keeps_team_management_owner_only_and_shares_owned_accounts_only() {
        let Some(state) = fixture().await else { return skip_without_db() };
        team_with_member(&state).await;
        for (method, path, body) in [
            ("POST", "/api/team/invites", Some(json!({ "email": "outsider@example.test" }))),
            ("DELETE", "/api/team", None),
        ] {
            assert_eq!(call(&state, method, path, "member", body).await.0, StatusCode::FORBIDDEN, "{path}");
        }
        // Any member writes limits in their own pool, for anyone but themselves.
        let empty = json!({ "expectedLimits": [], "limits": [] });
        assert_eq!(call(&state, "PUT", "/api/team/members/owner/limits", "member", Some(empty.clone())).await.0, StatusCode::OK);
        assert_eq!(call(&state, "PUT", "/api/team/members/member/limits", "member", Some(empty)).await.0, StatusCode::BAD_REQUEST);
        // Sharing and reading one's own usage are every member's.
        assert_eq!(call(&state, "PUT", "/api/team/shares", "member", Some(json!({ "accountIds": [] }))).await.0, StatusCode::OK);
        assert_eq!(call(&state, "PUT", "/api/team/shares", "outsider", Some(json!({ "accountIds": [] }))).await.0, StatusCode::NOT_FOUND);
        assert_eq!(call(&state, "GET", "/api/team/usage?since=0", "outsider", None).await.0, StatusCode::NOT_FOUND);

        assert_eq!(call(&state, "PUT", "/api/team/shares", "owner", Some(json!({ "accountIds": ["acct_theirs"] }))).await.0, StatusCode::BAD_REQUEST);
        assert_eq!(call(&state, "PUT", "/api/team/shares", "owner", Some(json!({ "accountIds": ["acct_cli"] }))).await.0, StatusCode::BAD_REQUEST);
        assert_eq!(call(&state, "PUT", "/api/team/shares", "owner", Some(json!({ "accountIds": [1] }))).await.0, StatusCode::BAD_REQUEST);
        assert_eq!(call(&state, "PUT", "/api/team/shares", "owner", Some(json!({ "accountIds": ["acct_1", "acct_2"] }))).await.0, StatusCode::OK);
        // Both are Restricted: the member sees them once they are Public.
        assert!(shared_ids(&state, "member").await.is_empty());
        for account in ["acct_1", "acct_2"] {
            let path = format!("/api/team/shares/{account}/access");
            assert_eq!(call(&state, "PUT", &path, "member", Some(json!({ "access": "public" }))).await.0, StatusCode::FORBIDDEN);
            assert_eq!(call(&state, "PUT", &path, "owner", Some(json!({ "access": "everyone" }))).await.0, StatusCode::BAD_REQUEST);
            let (status, answer) = call(&state, "PUT", &path, "owner", Some(json!({ "access": "public" }))).await;
            assert_eq!((status, &answer["share"]["access"]), (StatusCode::OK, &json!("public")));
        }
        assert_eq!(call(&state, "PUT", "/api/team/shares/acct_cli/access", "owner", Some(json!({ "access": "public" }))).await.0, StatusCode::NOT_FOUND);
        assert_eq!(shared_ids(&state, "member").await, ["acct_1", "acct_2"]);
        let (_, view) = call(&state, "GET", "/api/team", "member", None).await;
        let mut labels: Vec<String> = view["shares"].as_array().expect("shares").iter().map(|s| s["label"].as_str().expect("label").to_string()).collect();
        labels.sort();
        assert_eq!(labels, ["One", "Two"]);
        // Everyone reads the member list with the rows of their own pool only (the member gave
        // nobody a row, and the owner's rows for them are the owner's), and no invitations.
        let members = view["members"].as_array().expect("members");
        assert_eq!(members.iter().map(|m| m["userId"].as_str().expect("id")).collect::<Vec<_>>(), ["owner", "member"]);
        assert!(members.iter().all(|m| m["limits"] == json!([])));
        assert!(view.get("invites").is_none());
        assert_eq!(view["owner"]["email"], "owner@example.test");
    }

    #[tokio::test]
    async fn stores_limit_rows_reports_remaining_allowance_and_keeps_the_ledger() {
        let Some(state) = fixture().await else { return skip_without_db() };
        team_with_member(&state).await;
        call(&state, "PUT", "/api/team/shares", "owner", Some(json!({ "accountIds": ["acct_1", "acct_2"] }))).await;
        assert_eq!(
            call(
                &state,
                "PUT",
                "/api/team/members/member/limits",
                "owner",
                Some(json!({ "expectedLimits": [], "limits": [{ "scope": "pool:owner", "kind": "requests", "interval": "daily", "ceiling": 1.5 }] }))
            )
            .await
            .0,
            StatusCode::BAD_REQUEST
        );
        assert_eq!(
            call(&state, "PUT", "/api/team/members/outsider/limits", "owner", Some(json!({ "expectedLimits": [], "limits": [] }))).await.0,
            StatusCode::NOT_FOUND
        );
        // Even a first write must prove what it read: no revision guard, no write.
        assert_eq!(
            call(&state, "PUT", "/api/team/members/member/limits", "owner", Some(json!({ "limits": [] }))).await.0,
            StatusCode::CONFLICT
        );
        let (status, saved) = call(
            &state,
            "PUT",
            "/api/team/members/member/limits",
            "owner",
            Some(json!({ "expectedLimits": [], "limits": [
                { "scope": "pool:owner", "kind": "requests", "interval": "daily", "ceiling": 4 },
                { "scope": "account:acct_1", "kind": "usd", "interval": "monthly", "ceiling": 10 }
            ] })),
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        let mut fresh: Vec<(f64, f64)> =
            saved["limits"].as_array().expect("limits").iter().map(|l| (l["ceiling"].as_f64().expect("ceiling"), l["used"].as_f64().expect("used"))).collect();
        fresh.sort_by(|a, b| a.0.total_cmp(&b.0));
        assert_eq!(fresh, [(4.0, 0.0), (10.0, 0.0)]);

        let requests_limit = saved["limits"]
            .as_array()
            .expect("limits")
            .iter()
            .find(|l| l["kind"] == "requests")
            .expect("requests row")
            .clone();
        let id = requests_limit["id"].as_str().expect("id").to_string();
        let day = window_start(LimitInterval::Daily, state.now_ms());
        // Only reserved and consumed rows count against the daily ceiling.
        for (row, row_state) in [("r1", "consumed"), ("r2", "reserved"), ("r3", "released")] {
            sqlx::query(
                "INSERT INTO cloud_team_requests (id, limit_id, member_user_id, window_start, state, created_at) VALUES ($1, $2, 'member', $3, $4, $5)",
            )
            .bind(row)
            .bind(&id)
            .bind(day)
            .bind(row_state)
            .bind(state.now_ms())
            .execute(state.pool())
            .await
            .expect("ledger");
        }
        sqlx::query(
            "INSERT INTO request_logs (id, user_id, provider, model, account_id, status_code, latency_ms, cost, created_at)
             VALUES ('l1', 'member', 'claude-code', 'claude-sonnet-4', 'acct_1', 200, 1, 2.5, $1)",
        )
        .bind(kano_proxy_core::db::accounts::iso_from_ms(state.now_ms()))
        .execute(state.pool())
        .await
        .expect("log");
        let (_, view) = call(&state, "GET", "/api/team", "member", None).await;
        let limits = view["limits"].as_array().expect("limits");
        let requests = limits.iter().find(|l| l["kind"] == "requests").expect("requests");
        assert_eq!(requests["used"].as_f64(), Some(2.0));
        let usd = limits.iter().find(|l| l["kind"] == "usd").expect("usd");
        assert_eq!(usd["used"].as_f64(), Some(2.5));
        // The owner sees the same rows nested under the member.
        let (_, owner_view) = call(&state, "GET", "/api/team", "owner", None).await;
        let members = owner_view["members"].as_array().expect("members");
        let member = members.iter().find(|m| m["userId"] == "member").expect("member");
        assert_eq!(member["limits"].as_array().expect("limits").len(), 2);
        let owner = members.iter().find(|m| m["userId"] == "owner").expect("owner");
        assert_eq!(owner["limits"], json!([]));
    }

    #[tokio::test]
    async fn keeps_the_row_id_across_an_edit_and_drops_limits_of_an_unshared_account() {
        let Some(state) = fixture().await else { return skip_without_db() };
        team_with_member(&state).await;
        call(&state, "PUT", "/api/team/shares", "owner", Some(json!({ "accountIds": ["acct_1", "acct_2"] }))).await;
        let (_, saved) = call(
            &state,
            "PUT",
            "/api/team/members/member/limits",
            "owner",
            Some(json!({ "expectedLimits": [], "limits": [{ "scope": "pool:owner", "kind": "requests", "interval": "daily", "ceiling": 4 }] })),
        )
        .await;
        let id = saved["limits"][0]["id"].as_str().expect("id").to_string();
        let expected: Vec<Value> = saved["limits"]
            .as_array()
            .expect("limits")
            .iter()
            .map(|row| json!({ "id": row["id"], "revision": row["revision"] }))
            .collect();
        let (_, again) = call(
            &state,
            "PUT",
            "/api/team/members/member/limits",
            "owner",
            Some(json!({ "expectedLimits": expected, "limits": [
                { "scope": "pool:owner", "kind": "requests", "interval": "daily", "ceiling": 9 },
                { "scope": "account:acct_1", "kind": "requests", "interval": "daily", "ceiling": 2 }
            ] })),
        )
        .await;
        let team_row = again["limits"].as_array().expect("limits").iter().find(|l| l["scope"] == "pool:owner").expect("pool row");
        assert_eq!(team_row["id"], json!(id));
        assert_eq!(team_row["ceiling"], json!(9.0));

        // Un-sharing acct_1 takes its account row and that row's ledger with it.
        let account_id = again["limits"]
            .as_array()
            .expect("limits")
            .iter()
            .find(|l| l["scope"] == "account:acct_1")
            .expect("account row")["id"]
            .as_str()
            .expect("id")
            .to_string();
        sqlx::query("INSERT INTO cloud_team_requests (id, limit_id, member_user_id, window_start, state, created_at) VALUES ('r1', $1, 'member', $2, 'consumed', $3)")
            .bind(&account_id)
            .bind(window_start(LimitInterval::Daily, state.now_ms()))
            .bind(state.now_ms())
            .execute(state.pool())
            .await
            .expect("ledger");
        assert_eq!(call(&state, "PUT", "/api/team/shares", "owner", Some(json!({ "accountIds": ["acct_2"] }))).await.0, StatusCode::OK);
        let scopes: Vec<String> = sqlx::query_scalar("SELECT scope FROM cloud_team_limits ORDER BY scope").fetch_all(state.pool()).await.expect("scopes");
        assert_eq!(scopes, ["pool:owner"]);
        let ledger: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM cloud_team_requests").fetch_one(state.pool()).await.expect("count");
        assert_eq!(ledger, 0);
    }

    #[tokio::test]
    async fn reports_usage_since_each_share_began_to_the_owner_for_every_share_and_to_a_sharer_for_their_own() {
        let Some(state) = fixture().await else { return skip_without_db() };
        team_with_member(&state).await;
        call(&state, "PUT", "/api/team/shares", "owner", Some(json!({ "accountIds": ["acct_1", "acct_2"] }))).await;
        let stamp = kano_proxy_core::db::accounts::iso_from_ms(state.now_ms());
        for (id, user, model, account, cost) in [
            ("l1", "member", "claude-sonnet-4", "acct_1", 1.0),
            ("l2", "member", "claude-sonnet-4", "acct_1", 2.0),
            ("l3", "member", "claude-opus-4", "acct_2", 4.0),
            ("l4", "outsider", "claude-sonnet-4", "acct_1", 8.0),
            ("l5", "member", "claude-sonnet-4", "acct_theirs", 16.0),
        ] {
            sqlx::query(
                "INSERT INTO request_logs (id, user_id, provider, model, account_id, status_code, latency_ms, cost, created_at)
                 VALUES ($1, $2, 'claude-code', $3, $4, 200, 1, $5, $6)",
            )
            .bind(id)
            .bind(user)
            .bind(model)
            .bind(account)
            .bind(cost)
            .bind(&stamp)
            .execute(state.pool())
            .await
            .expect("log");
        }
        // The member uses an account of their own privately, then shares it and uses it
        // themselves; the owner uses it too. Only what began after the share is the team's.
        seed_account(state.pool(), "acct_m", "member", "codex", "Member's", 0, "2026-01-01T00:00:00.000Z").await;
        let before = kano_proxy_core::db::accounts::iso_from_ms(state.now_ms() - 3_600_000);
        let codex_log = |id: &'static str, user: &'static str, cost: f64, created_at: String, started_at: Option<String>| {
            let db = state.pool().clone();
            async move {
                sqlx::query(
                    "INSERT INTO request_logs (id, user_id, provider, model, account_id, status_code, latency_ms, cost, created_at, started_at)
                     VALUES ($1, $2, 'codex', 'codex/gpt-5', 'acct_m', 200, 1, $3, $4, $5)",
                )
                .bind(id)
                .bind(user)
                .bind(cost)
                .bind(created_at)
                .bind(started_at)
                .execute(&db)
                .await
                .expect("log");
            }
        };
        codex_log("l_private", "member", 32.0, before.clone(), None).await;
        call(&state, "PUT", "/api/team/shares", "member", Some(json!({ "accountIds": ["acct_m"] }))).await;
        let after = kano_proxy_core::db::accounts::iso_from_ms(state.now_ms() + 1);
        // Logged after the share but begun before it: still private.
        codex_log("l_straddle", "member", 64.0, after.clone(), Some(before)).await;
        codex_log("l6", "member", 0.5, after.clone(), None).await;
        codex_log("l7", "owner", 0.25, after, None).await;
        call(&state, "PUT", "/api/team/members/member/limits", "owner", Some(json!({ "expectedLimits": [], "limits": [{ "scope": "account:acct_1", "kind": "unlimited", "interval": "total", "ceiling": 0 }] }))).await;
        let now = state.now_ms();
        assert_eq!(call(&state, "GET", "/api/team/usage", "owner", None).await.0, StatusCode::BAD_REQUEST);
        assert_eq!(call(&state, "GET", "/api/team/usage?window=monthly", "owner", None).await.0, StatusCode::BAD_REQUEST);
        assert_eq!(call(&state, "GET", "/api/team/usage?since=soon", "owner", None).await.0, StatusCode::BAD_REQUEST);
        let too_old = now - 91 * 86_400_000;
        assert_eq!(call(&state, "GET", &format!("/api/team/usage?since={too_old}"), "owner", None).await.0, StatusCode::BAD_REQUEST);
        let since = now - 86_400_000;
        let (status, usage) = call(&state, "GET", &format!("/api/team/usage?since={since}"), "owner", None).await;
        assert_eq!(status, StatusCode::OK);
        let row = |user: &str, name: &str, account: &str, model: &str, requests: i64, spend: f64| {
            json!({ "memberUserId": user, "memberEmail": format!("{user}@example.test"), "memberName": name, "accountId": account, "model": model, "requests": requests, "spend": spend })
        };
        assert_eq!(
            usage["rows"],
            json!([
                row("member", "Member", "acct_1", "claude-sonnet-4", 2, 3.0),
                row("member", "Member", "acct_2", "claude-opus-4", 1, 4.0),
                row("member", "Member", "acct_m", "codex/gpt-5", 1, 0.5),
                row("owner", "Owner", "acct_m", "codex/gpt-5", 1, 0.25),
            ])
        );
        // Who may use each account: its sharer and every member it is Public to or a row of
        // theirs in the sharer's pool covers; the team owner has no implicit access.
        assert_eq!(usage["access"], json!({ "acct_1": ["owner", "member"], "acct_2": ["owner"], "acct_m": ["member"] }));
        // A member reads the shares they are the sharer of, their own use included.
        let (_, theirs) = call(&state, "GET", &format!("/api/team/usage?since={since}"), "member", None).await;
        assert_eq!(theirs["rows"], json!([row("member", "Member", "acct_m", "codex/gpt-5", 1, 0.5), row("owner", "Owner", "acct_m", "codex/gpt-5", 1, 0.25)]));
        assert_eq!(theirs["access"], json!({ "acct_m": ["member"] }));
        // Public, it is everyone's.
        call(&state, "PUT", "/api/team/shares/acct_m/access", "member", Some(json!({ "access": "public" }))).await;
        let (_, theirs) = call(&state, "GET", &format!("/api/team/usage?since={since}"), "member", None).await;
        assert_eq!(theirs["access"], json!({ "acct_m": ["owner", "member"] }));
    }

    #[tokio::test]
    async fn lets_a_member_leave_and_the_owner_delete_the_team_with_everything_on_it() {
        let Some(state) = fixture().await else { return skip_without_db() };
        team_with_member(&state).await;
        call(&state, "PUT", "/api/team/shares", "owner", Some(json!({ "accountIds": ["acct_1", "acct_2"] }))).await;
        sqlx::query("INSERT INTO cloud_team_pool_order (user_id, account_id, priority) VALUES ('member', 'acct_1', 1)")
            .execute(state.pool())
            .await
            .expect("order");

        call(&state, "PUT", "/api/team/members/member/limits", "owner", Some(json!({ "expectedLimits": [], "limits": [{ "scope": "pool:owner", "kind": "requests", "interval": "daily", "ceiling": 4 }] }))).await;
        assert_eq!(call(&state, "DELETE", "/api/team/members/owner", "owner", None).await.0, StatusCode::BAD_REQUEST);
        assert_eq!(call(&state, "DELETE", "/api/team/members/outsider", "owner", None).await.0, StatusCode::NOT_FOUND);
        assert_eq!(call(&state, "DELETE", "/api/team/members/owner", "member", None).await.0, StatusCode::FORBIDDEN);
        assert_eq!(call(&state, "DELETE", "/api/team/members/member", "member", None).await.0, StatusCode::OK);
        assert_eq!(call(&state, "GET", "/api/team", "member", None).await.1, json!({ "team": Value::Null, "invitations": [] }));
        for table in ["cloud_team_limits", "cloud_team_pool_order"] {
            let count: i64 = sqlx::query_scalar(&format!("SELECT COUNT(*) FROM {table}")).fetch_one(state.pool()).await.expect("count");
            assert_eq!(count, 0, "{table}");
        }
        assert_eq!(call(&state, "DELETE", "/api/team", "owner", None).await.0, StatusCode::OK);
        for table in ["cloud_teams", "cloud_team_members", "cloud_team_shares", "cloud_team_invites"] {
            let count: i64 = sqlx::query_scalar(&format!("SELECT COUNT(*) FROM {table}")).fetch_one(state.pool()).await.expect("count");
            assert_eq!(count, 0, "{table}");
        }
    }

    #[tokio::test]
    async fn checks_owner_origin_row_ownership_and_revision_before_resetting() {
        let Some(state) = fixture().await else { return skip_without_db() };
        team_with_member(&state).await;
        let (_, saved) = call(
            &state,
            "PUT",
            "/api/team/members/member/limits",
            "owner",
            Some(json!({ "expectedLimits": [], "limits": [{ "scope": "pool:owner", "kind": "requests", "interval": "weekly", "ceiling": 4 }] })),
        )
        .await;
        let row = saved["limits"][0].clone();
        let id = row["id"].as_str().expect("id").to_string();
        let revision = row["revision"].as_i64().expect("revision");
        let path = format!("/api/team/members/member/limits/{id}/reset");
        // Nobody resets a row outside their own pool, the limited member included.
        assert_eq!(call(&state, "POST", &path, "member", Some(json!({ "revision": revision }))).await.0, StatusCode::NOT_FOUND);
        assert_eq!(call(&state, "POST", &path, "outsider", Some(json!({ "revision": revision }))).await.0, StatusCode::NOT_FOUND);
        assert_eq!(call(&state, "POST", &path, "owner", Some(json!({ "revision": -1 }))).await.0, StatusCode::BAD_REQUEST);
        let owner_path = format!("/api/team/members/owner/limits/{id}/reset");
        assert_eq!(call(&state, "POST", &owner_path, "owner", Some(json!({ "revision": revision }))).await.0, StatusCode::NOT_FOUND);
        assert_eq!(
            request(&state, "POST", &path, Some("owner"), Some("https://elsewhere.example"), Some(json!({ "revision": revision }))).await.0,
            StatusCode::FORBIDDEN
        );
        let (status, reset) = call(&state, "POST", &path, "owner", Some(json!({ "revision": revision }))).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(reset["limit"]["id"], json!(id));
        assert_eq!(reset["limit"]["used"], json!(0.0));
        assert_eq!(reset["limit"]["revision"], json!(revision + 1));
        assert_eq!(reset["limit"]["nextResetAt"], row["nextResetAt"]);
        // A replay is a conflict, and so is an edit carrying the stale revision.
        assert_eq!(call(&state, "POST", &path, "owner", Some(json!({ "revision": revision }))).await.0, StatusCode::CONFLICT);
        let stale = call(
            &state,
            "PUT",
            "/api/team/members/member/limits",
            "owner",
            Some(json!({ "limits": [], "expectedLimits": [{ "id": id, "revision": revision }] })),
        )
        .await;
        assert_eq!(stale.0, StatusCode::CONFLICT);
        assert_eq!(call(&state, "GET", "/api/team", "member", None).await.1["limits"].as_array().expect("limits").len(), 1);
    }
}
