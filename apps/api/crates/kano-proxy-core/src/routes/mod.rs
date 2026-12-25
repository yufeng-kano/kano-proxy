//! HTTP route groups. `core_routes` assembles them; each group module owns its paths.

pub(crate) mod anthropic;
pub mod auth;
pub mod changelog;
pub mod cli;
pub mod cli_shared;
pub mod cli_v1;
pub mod custom_providers;
pub mod group_endpoints;
pub(crate) mod group_mcp;
pub mod keys;
pub(crate) mod logs;
pub(crate) mod mcp_connector_use;
pub mod model_groups;
pub mod models;
pub(crate) mod openai;
pub mod providers;
pub(crate) mod resolve_request;
pub(crate) mod responses;
pub(crate) mod usage;

use axum::Router;

use crate::AppState;

/// All core route groups, without state applied (so the composing binary can merge its own).
///
/// `/api/*` carries the admin CORS rule: cookie-credentialed and locked
/// to `APP_URL`, so a page on any other origin gets no `Access-Control-Allow-Origin` header
/// and cannot read an admin response. Admin JSON is `no-store` (`http::cors`).
/// `shadowed` lists core paths the composing binary serves itself (docs/rust-server.md § Module map);
/// the core skips mounting those groups so `Router::merge` never sees a duplicate. Only
/// `/api/changelog` is shadowable today (the server binary shadows nothing).
pub fn core_routes(state: &AppState, shadowed: &[String]) -> Router<AppState> {
    let shadows = |path: &str| shadowed.iter().any(|s| s == path);
    let admin = Router::new()
        .nest("/api/auth", auth::routes())
        .nest("/api/keys", keys::routes())
        .nest("/api/cli", cli::routes())
        .nest("/api/providers", providers::routes())
        .nest("/api/custom-providers", custom_providers::routes())
        .nest("/api/models", models::routes())
        .nest("/api/model-groups", model_groups::routes())
        .nest("/api/usage", usage::routes())
        .nest("/api/logs", logs::routes())
        .nest("/api/mcp-connector-use", mcp_connector_use::routes())
        .nest("/api/remote-control", crate::remote_control::api_routes())
        .merge(if shadows("/api/changelog") { Router::new() } else { Router::new().nest("/api/changelog", changelog::routes()) })
        .layer(crate::http::cors::admin_cors(&state.config().app_url))
        .layer(crate::http::cors::no_store_layer());
    // `/cli/v1` is its own namespace beside `/api/*`: token-authenticated, never
    // session, and no CORS — the CLI is the only caller (docs/cli.md § Server routes).
    // The LLM surfaces (`/openai/v1`, `/anthropic`, `/g`) carry permissive, never credentialed
    // CORS and the API-key middleware, which also runs the composing binary's `RequestPolicy`
    // (`openai::llm_routes`).
    Router::new()
        .merge(admin)
        .nest("/cli/v1", cli_v1::routes())
        .merge(openai::llm_routes(state))
}
