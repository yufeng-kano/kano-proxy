//! The kano-proxy server: the core composed with Teams and App connect (docs/rust-server.md,
//! docs/extensions.md).
//!
//! The team pool extension runs inside dispatch; the team and app connect routes are merged
//! after the core's, and their retention runs inside the core's daily scheduler. With
//! `PUBLIC_SITE=true` the usage notice also names the operator's Terms of Service and Privacy
//! Notice (docs/public-pages.md).

use std::sync::Arc;

use kano_proxy_api::connect::routes::connect_routes;
use kano_proxy_api::maintenance::retention::sweep_team_ledgers_limits_and_connect_codes;
use kano_proxy_api::teams::pool::TeamPoolExtension;
use kano_proxy_api::teams::routes::team_routes;
use kano_proxy_api::{migrations, ServerConfig};
use kano_proxy_core::maintenance::retention::{spawn_scheduler, ExtraSweep};
use kano_proxy_core::routes::cli_shared::tunnel_registry_for;
use kano_proxy_core::{build_router, db, serve, AppState, CoreConfig, Extensions};

/// The later of the Terms of Service and Privacy Notice "Last updated" dates in
/// `apps/web/src/i18n/legal.ts`, which the usage notice's checkbox names on a public site. Move
/// it with them: a new date asks every user to accept again (docs/public-pages.md).
const TERMS_DATE: &str = "2026-12-21";

/// The terms date the usage notice carries: only a public site names the legal pages.
fn terms_date(public_site: bool) -> Option<&'static str> {
    public_site.then_some(TERMS_DATE)
}

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    tracing_subscriber::fmt()
        .with_env_filter(tracing_subscriber::EnvFilter::try_from_default_env().unwrap_or_else(|_| "info".into()))
        .init();
    let config = CoreConfig::from_env()?;
    let server = Arc::new(ServerConfig::from_env()?);
    let pool = db::connect(&config.database_url).await?;
    // The core history first, then Teams and App connect: their tables reference core rows.
    db::migrate(&pool, db::CORE_MIGRATIONS_TABLE, db::CORE_MIGRATIONS).await?;
    db::migrate(&pool, migrations::SERVER_MIGRATIONS_TABLE, migrations::SERVER_MIGRATIONS).await?;

    let addr = config.listen_addr;
    let state = AppState::builder(config, pool.clone())
        .pool_extension(Some(Arc::new(TeamPoolExtension::new())))
        .tunnels(tunnel_registry_for(pool))
        .terms_date(terms_date(server.public_site))
        .build();
    let extensions = Extensions { routes: Some(team_routes().merge(connect_routes(server))), shadowed_paths: Vec::new() };

    // Daily at 03:17 UTC: the core sweep, then this one, then the price table refresh.
    let sweep: ExtraSweep = Arc::new(|cx: AppState| {
        Box::pin(async move {
            if let Err(error) = sweep_team_ledgers_limits_and_connect_codes(cx.pool(), cx.now_ms()).await {
                tracing::error!(%error, "team and app connect retention sweep failed");
            }
        })
    });
    spawn_scheduler(state.clone(), Some(sweep));

    // The stop signal drains these tunnels: the CLIs hear `1012` and reconnect to the next process.
    let tunnels = state.tunnels().clone();
    serve(addr, build_router(state, extensions), tunnels).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_public_site_names_the_terms_in_the_usage_notice() {
        assert_eq!(terms_date(false), None);
        assert_eq!(terms_date(true), Some(TERMS_DATE));
        assert_eq!(TERMS_DATE, "2026-12-21");
    }
}
