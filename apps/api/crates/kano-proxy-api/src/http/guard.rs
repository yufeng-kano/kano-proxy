//! The session + Origin gate the server binary's own APIs (teams, app connect) share.
//!
//! Such an API is cookie-authenticated, so a state-changing request must come from the app's
//! own origin; a GET is read-only and needs only the session. The session must also have
//! accepted the current usage notice, which the core's `SessionUser` extractor would check but
//! this loader does not (docs/extensions.md § Usage notice). Every response is `no-store`.

use axum::extract::Request;
use axum::http::{header, HeaderValue, Method, StatusCode};
use axum::response::Response;
use kano_proxy_core::auth::session::{load_session_user, SessionUser};
use kano_proxy_core::http::cors::is_app_origin;
use kano_proxy_core::AppState;

use super::errors::api_error;

/// Loads the session (from the request extensions when a middleware already did, otherwise
/// from the cookie) and puts it back into the extensions for the handler's extractor.
pub async fn resolve_session(state: &AppState, req: &mut Request) -> Result<Option<SessionUser>, sqlx::Error> {
    if let Some(found) = req.extensions().get::<SessionUser>() {
        return Ok(Some(found.clone()));
    }
    let cookie = req.headers().get(header::COOKIE).and_then(|v| v.to_str().ok()).map(str::to_string);
    let user = load_session_user(state, cookie.as_deref()).await?;
    if let Some(found) = &user {
        req.extensions_mut().insert(found.clone());
    }
    Ok(user)
}

/// `None` admits the request. `Some(response)` is the refusal, already `no-store`.
pub async fn check(state: &AppState, req: &mut Request, unauthorized: &str) -> Option<Response> {
    let session = match resolve_session(state, req).await {
        Ok(Some(session)) => session,
        Ok(None) => return Some(api_error(StatusCode::UNAUTHORIZED, unauthorized)),
        // Not a 401: the web app leaves the page for sign-in on one.
        Err(_) => return Some(api_error(StatusCode::INTERNAL_SERVER_ERROR, "internal_error")),
    };
    // The body the SPA keys on to open the notice page, as the core answers it.
    if !state.notice().accepted_by(&session.user) {
        return Some(api_error(StatusCode::FORBIDDEN, "notice_required"));
    }
    if req.method() != Method::GET {
        let origin = req.headers().get(header::ORIGIN).and_then(|v| v.to_str().ok()).unwrap_or_default();
        if !is_app_origin(&state.config().app_url, origin) {
            return Some(api_error(StatusCode::FORBIDDEN, "Invalid request origin"));
        }
    }
    None
}

/// These responses are per-user and must never be held by a shared cache.
pub fn no_store(mut response: Response) -> Response {
    response.headers_mut().insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    response
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::{test_pool, mock_state, seed_user, seed_user_without_notice, skip_without_db};
    use kano_proxy_core::db::users::{accept_notice, find_user_by_id};
    use serde_json::{json, Value};

    async fn checked(state: &AppState, session: SessionUser) -> Option<(StatusCode, Value)> {
        let mut req = Request::builder().uri("/api/team").body(axum::body::Body::empty()).expect("request");
        req.extensions_mut().insert(session);
        let response = check(state, &mut req, "Unauthorized").await?;
        let status = response.status();
        let bytes = http_body_util::BodyExt::collect(response.into_body()).await.expect("body").to_bytes();
        Some((status, serde_json::from_slice(&bytes).expect("json")))
    }

    /// Teams and app connect both open with `check`; none of them answers a user who has
    /// not accepted the current notice, and accepting it is all it takes.
    #[tokio::test]
    async fn team_and_connect_routes_wait_for_the_usage_notice() {
        let Some(pool) = test_pool().await else { return skip_without_db() };
        let (state, _) = mock_state(pool.clone());
        seed_user_without_notice(&pool, "new").await;
        let session = |user| SessionUser { user };

        let user = find_user_by_id(&pool, "new").await.expect("read").expect("row");
        assert_eq!(checked(&state, session(user)).await, Some((StatusCode::FORBIDDEN, json!({ "error": "notice_required" }))));

        accept_notice(&pool, "new", &state.notice().version).await.expect("accept");
        let user = find_user_by_id(&pool, "new").await.expect("read").expect("row");
        assert_eq!(checked(&state, session(user)).await, None);
        assert_eq!(checked(&state, session(seed_user(&pool, "seeded").await)).await, None, "the fixture user has accepted");
    }
}
