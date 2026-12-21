//! Error envelopes for the server binary's own session APIs (teams, app connect), built on the
//! core's [`kano_proxy_core::http::errors::admin_error`] (docs/api.md § Errors).
//!
//! They answer `{"error": "<message>"}`, which is what the SPA renders, with
//! `Cache-Control: no-store`.

use axum::http::StatusCode;
use axum::response::Response;
use kano_proxy_core::http::errors::admin_error;

use super::guard::no_store;

/// `{"error": "<message>"}` with `Cache-Control: no-store`, for the session-authenticated
/// team and app connect APIs.
pub fn api_error(status: StatusCode, message: &str) -> Response {
    no_store(admin_error(status, message))
}

#[cfg(test)]
mod tests {
    use super::*;
    use http_body_util::BodyExt;
    use serde_json::json;

    async fn body_json(response: Response) -> serde_json::Value {
        let bytes = response.into_body().collect().await.expect("body").to_bytes();
        serde_json::from_slice(&bytes).expect("json body")
    }

    #[tokio::test]
    async fn api_errors_are_a_plain_message() {
        let response = api_error(StatusCode::FORBIDDEN, "Invalid request origin");
        assert_eq!(response.status(), StatusCode::FORBIDDEN);
        assert_eq!(response.headers().get("cache-control").unwrap(), "no-store");
        assert_eq!(body_json(response).await, json!({ "error": "Invalid request origin" }));
    }
}
