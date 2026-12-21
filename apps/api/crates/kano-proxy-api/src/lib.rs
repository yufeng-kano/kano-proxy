//! The server binary's library: Teams, App connect and their retention, composed onto the
//! `kano-proxy-core` crate by `main.rs` (docs/rust-server.md, docs/extensions.md). The docs
//! section each module's doc comment names is its contract.

pub mod config;
pub mod connect;
pub mod http;
pub mod maintenance;
pub mod migrations;
pub mod teams;
pub mod time_utils;

#[cfg(test)]
pub mod test_support;

pub use config::ServerConfig;
