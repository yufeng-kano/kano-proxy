# Rust server

The server is a Rust binary and a PostgreSQL database, run with docker compose on a machine the operator controls. This document is the rationale the stack rule requires for the primary language and runtime (operator decision, 2026-09-15).

## Why

- A serverless runtime such as Cloudflare Workers shapes the product around its limits: 128 MB of isolate memory (too little for an in-process tokenizer), CPU-time ceilings, no interactive database transactions, `waitUntil` lifetimes for stream settlement, and platform-injected egress headers that make chatgpt.com answer `403` ([providers.md](./providers.md) § The chatgpt.com wall).
- One Rust process on ordinary Linux has none of them: real database transactions, in-process caches, an in-process WebSocket registry for CLI tunnels, direct upstream egress, and no per-request compute ceiling.
- The CLI is Rust too, so the tunnel protocol has one definition per side instead of two implementations.
- Self-hosting is `docker compose up` with a `.env` file.

Layout and module boundaries: [project-structure.md](./project-structure.md). The backend is one Cargo workspace with two crates: `kano-proxy-core`, a library holding every provider, protocol, routing, auth and storage concern, and `kano-proxy-api`, the server binary that composes it with Teams and App connect. The binary sets the pool extension, the tunnel registry and the terms date on `AppState::builder`, then calls `build_router(AppState, Extensions)` with its extra routes (`Extensions::routes`). Nothing is registered globally, so two routers built from the same source never see each other's. The seams, including the ones nothing in this repository passes, are in [extensions.md](./extensions.md).

## Storage

PostgreSQL. The core's `migrations/0001_core_baseline.sql` keeps the original column shapes: TEXT ids, ISO-8601 text timestamps and 0/1 integer flags on the baseline's tables; columns added later use native types where that reads straight into Rust (`BOOLEAN`). The Teams and App connect tables, from the server crate's own `migrations/`, use epoch-millisecond `BIGINT` timestamps. The two histories are separate: the core records in `core_migrations`, the server binary in `cloud_migrations`, and the core always applies first. The runner, the history tables and the immutability rule are in [database.md](./database.md) § Migrations.

Caches, the tunnel and the daily sweep are in-process: TTL caches for model catalogs, reasoning replay and the price table; a registry keyed by `cli_providers.id` preserving [cli.md](./cli.md) frames, bounds and close codes; a scheduled task for retention and price refresh, into which the server binary adds its own retention sweep (`ExtraSweep`). Teams cache nothing: every attempt on a shared account reads its authorization from the database ([teams.md](./teams.md) § Core dependency: pool extension). Egress is direct, so `count_tokens` runs its tokenizer here.

## Configuration

Everything is environment variables, listed in `.env.example` and documented in [deployment.md](./deployment.md) § Configuration. The process itself reads `DATABASE_URL`, `LISTEN_ADDR` (default `0.0.0.0:8787`) and `WEB_DIST_DIR` (a built SPA to serve; unset serves the API only). The core reads its variables into `CoreConfig`; the server binary reads its own two, `CONNECT_APPS_JSON` and `PUBLIC_SITE`, into `ServerConfig` (`apps/api/crates/kano-proxy-api/src/config.rs`), and a malformed value of either stops the start.

## Persisted formats

Stored rows and issued credentials use fixed byte layouts, which the crypto module must keep: API keys `sk-kano-proxy-` + base64url(24 bytes) looked up by hex SHA-256; session cookie `kano-proxy_session=<id>.<hex HMAC-SHA256>`; credentials `base64(iv12 ‖ AES-256-GCM ciphertext)` with the key derivation in [auth.md](./auth.md) § Encryption; CLI access tokens `base64url(JSON).hexHMAC`. Unit tests pin these against fixtures generated with an independent implementation. The tunnel protocol is `proto = 1`.

## Verification

Commands, database-backed tests and the cost rule: [testing.md](./testing.md).

## Module map and shared seams

Each crate is one module per concern, in snake_case; `docs/` is the contract for each one, named in its doc comment.

Shared seams are owned by the core crate's root. A module needing a change to one reports it rather than changing it in place, so the seam stays consistent for every module:

| Seam | Rust |
|---|---|
| Configuration | `CoreConfig` (`config.rs`) |
| Storage | `AppState::pool()` (`sqlx` Postgres), `db::*` query modules, `db::test_support` for tests |
| Outbound HTTP | `AppState::transport()` (`upstream::UpstreamTransport`; `MockTransport` in tests) |
| Cache | `AppState::cache()` (`cache::Cache`, TTL per put) |
| Background work | `tokio::spawn` |
| Errors | `http::ApiError` (surface-aware envelopes, `x-should-retry`); `http::errors::admin_error` for the management routes' `{"error": …}` body |
| Identity | `extensions::ApiKeyIdentity` in request extensions; the `auth::session::SessionUser` / `MaybeSessionUser` extractors |
| Extensions | `extensions::{RequestPolicy, Extensions}`, `pool::PoolExtension`, `app::AppStateBuilder` |
| Adapters | `providers::ProviderAdapter` (`async_trait`), `AcquiredAccount`, `ChatCompletionRequest` |
| Time | `app::now_ms()` (epoch ms), `ids::now_iso()` (ISO-8601 with milliseconds, `Z`) |
| Responses | `axum::response::Response` with `Body::from_stream` for SSE; `bytes::Bytes` for bounded bodies |

Conventions:

- JSON is `serde_json::Value` with `preserve_order`, so object key order stays stable for the prefix hashes and golden tests that depend on it. Typed structs are used where a shape is stable (rows, credentials, usage).
- Streams are never buffered whole: converters operate line by line (`proxy::sse_lines`) and dispatch pipes with bounded backpressure, as [api.md](./api.md) § Streaming requires. Bounded reads (JSON error bodies, non-stream responses) go through `UpstreamResponse::bytes()`.
- Route handlers return a `Response`, building errors from `ApiError` or `admin_error`; storage errors map to `500 internal_error`, never a panic. Logging goes through `tracing` and never includes prompts, completions, tokens or secrets ([logging.md](./logging.md)).
- Tests live beside what they test: pure modules as `#[cfg(test)] mod tests`, HTTP surfaces through `axum::Router` + `tower::ServiceExt::oneshot`, upstreams through `MockTransport`, storage through `db::test_support::test_pool()` in the core and `test_support::test_pool()` in the server crate (a fresh database per test on `KANO_TEST_DATABASE_URL`, migrated with the core history, and in the server crate with the second history after it; [testing.md](./testing.md)). No test reaches a real upstream.

### The server crate

`apps/api/crates/kano-proxy-api` is a library (`kano_proxy_api`) and the binary (`kano-proxy-api`). It depends on `kano-proxy-core`; the core never depends on it, and the core never reads another user's rows except through the pool extension it is given.

| Module | Role |
|---|---|
| `main.rs` | The binary: reads `CoreConfig` and `ServerConfig`, connects, applies the core history then `migrations`, builds `AppState` with `teams::pool::TeamPoolExtension`, the tunnel registry and the terms date (only with `PUBLIC_SITE=true`), merges the team and connect routes, starts the daily scheduler with the extra sweep, and serves with the tunnel drain |
| `config.rs` | `ServerConfig::from_env`: `CONNECT_APPS_JSON` and `PUBLIC_SITE` |
| `migrations.rs` | `SERVER_MIGRATIONS` and its history table, `cloud_migrations`; the schema-upgrade tests ([testing.md](./testing.md) § Schema upgrades) |
| `teams/` | Teams ([teams.md](./teams.md)): `pool.rs` implements `PoolExtension`; `limits.rs` the limit rows and the atomic reservation ledger; `windows.rs` the limit windows; `store.rs` teams, members, invites, shares and limits; `routes.rs` `/api/team*` |
| `connect/` | App connect ([app-connect.md](./app-connect.md)): `store.rs` the hashed single-use codes and the one-transaction key exchange; `routes.rs` `/api/connect/*` |
| `http/` | `errors.rs`, the `{"error": …}` envelopes on the core's `admin_error`; `guard.rs`, the session, usage-notice and Origin gate that every team route and the authorize page's connect routes pass (`POST /api/connect/token`, the app backend's call, authenticates with the app's secret instead) |
| `maintenance/retention.rs` | The extra sweep: aged team ledger rows, limits that govern nothing any more, expired connect codes |
| `time_utils.rs` | UTC calendar arithmetic in epoch milliseconds |
| `test_support.rs` | Test only: a fresh database per test with both histories, and fixtures |
