//! `GET /api/mcp-connector-use` — the Access page's Connectors tab: which launch keys called
//! which claude.ai connectors (docs/mcp-connectors.md § What is recorded, docs/auth.md).

use axum::extract::State;
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use axum::{Json, Router};
use serde_json::json;

use crate::auth::session::SessionUser;
use crate::db::mcp_connector_use::list_for_user;
use crate::http::errors::admin_error as error;
use crate::AppState;

/// The tab lists the latest rows; a launch per day for 90 days with a handful of connectors
/// each stays well under this.
const MAX_ROWS: i64 = 200;

pub fn routes() -> Router<AppState> {
    Router::new().route("/", get(list))
}

async fn list(State(state): State<AppState>, session: SessionUser) -> Response {
    match list_for_user(state.pool(), &session.user.id, MAX_ROWS).await {
        Ok(rows) => Json(json!({ "rows": rows })).into_response(),
        Err(_) => error(StatusCode::INTERNAL_SERVER_ERROR, "internal_error"),
    }
}

#[cfg(test)]
mod tests {
    use axum::body::Body;
    use axum::http::{Request, StatusCode};
    use http_body_util::BodyExt;
    use serde_json::{json, Value};
    use tower::ServiceExt;

    use crate::auth::session::create_session;
    use crate::db::mcp_connector_use::{record_call, ConnectorCall};
    use crate::db::test_support::{insert_user, skip_without_db, test_pool, test_router, test_state};
    use crate::upstream::MockTransport;

    fn call<'a>(user_id: &'a str, key: &'a str, server: &'a str) -> ConnectorCall<'a> {
        ConnectorCall {
            user_id,
            api_key_id: key,
            api_key_name: "claude-code-launch@my-mac",
            device_id: Some("dev_1"),
            device_name: Some("my-mac"),
            account_id: "acc_1",
            account_label: Some("me@example.com"),
            server_id: server,
            server_name: Some("Gmail"),
            failed: false,
        }
    }

    /// The tab shows the caller's own rows only, and no key, device or account id leaves the
    /// server.
    #[tokio::test]
    async fn the_list_is_the_callers_own_and_carries_no_ids() {
        let Some(pool) = test_pool().await else { return skip_without_db() };
        let state = test_state(pool, MockTransport::new());
        let me = insert_user(state.pool(), "use-me@example.com").await;
        let other = insert_user(state.pool(), "use-other@example.com").await;
        record_call(state.pool(), &call(&me.id, "key_mine", "mcpsrv_gmail")).await.unwrap();
        record_call(state.pool(), &call(&other.id, "key_theirs", "mcpsrv_gmail")).await.unwrap();

        let (_, cookie) = create_session(&state, &me.id, false).await.unwrap();
        let cookie = cookie.split(';').next().unwrap().to_string();
        let request = Request::builder()
            .uri("/api/mcp-connector-use")
            .header("cookie", &cookie)
            .header("origin", "https://app.example.com")
            .body(Body::empty())
            .unwrap();
        let response = test_router(state.clone()).oneshot(request).await.unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        let body: Value = serde_json::from_slice(&response.into_body().collect().await.unwrap().to_bytes()).unwrap();
        let rows = body["rows"].as_array().unwrap();
        assert_eq!(rows.len(), 1, "only the caller's");
        assert_eq!(rows[0]["server_name"], "Gmail");
        assert_eq!(rows[0]["key_live"], json!(false), "no such key row");
        let text = body.to_string();
        for id in ["key_mine", "dev_1", "acc_1"] {
            assert!(!text.contains(id), "{id} never leaves the server");
        }

        let anonymous = Request::builder().uri("/api/mcp-connector-use").body(Body::empty()).unwrap();
        assert_eq!(test_router(state).oneshot(anonymous).await.unwrap().status(), StatusCode::UNAUTHORIZED);
    }
}
