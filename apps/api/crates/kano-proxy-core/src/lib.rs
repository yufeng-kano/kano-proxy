//! kano-proxy server core (docs/rust-server.md).
//!
//! The server binary (kano-proxy-api) composes the core at start: a pool extension through
//! [`AppState::builder`], which also takes a request policy that the binary does not install,
//! and extra routes through [`app::build_router`] with [`extensions::Extensions`], so two
//! routers never leak into each other. The documentation under `docs/` is the contract for
//! every module here (docs/rust-server.md § Module map).

pub mod app;
pub mod auth;
pub mod cache;
pub mod catalog;
pub mod changelog;
pub mod config;
pub mod convert;
pub mod crypto;
pub mod db;
pub mod extensions;
pub mod http;
pub mod ids;
pub mod logging;
pub mod maintenance;
pub mod pool;
pub mod pricing;
pub mod provider_id;
pub mod providers;
pub mod proxy;
pub mod remote_control;
pub mod routes;
pub mod routing;
pub mod tunnel;
pub mod upstream;
pub mod utils;

pub use app::{build_router, serve, AppState};
pub use config::CoreConfig;
pub use extensions::Extensions;
