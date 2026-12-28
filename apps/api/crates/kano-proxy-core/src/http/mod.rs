//! HTTP envelope helpers shared by every route group (docs/api.md § Errors).

pub mod cors;
pub mod errors;

pub use errors::{ApiError, Surface};

use axum::body::Body;
use axum::http::{header, StatusCode};
use axum::response::Response;
use serde_json::Value;

pub(crate) fn json_response(status: StatusCode, body: &Value) -> Response {
    Response::builder()
        .status(status)
        .header(header::CONTENT_TYPE, "application/json")
        .body(Body::from(body.to_string()))
        .expect("response builds")
}
