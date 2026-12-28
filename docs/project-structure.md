# Project structure

```text
kano-proxy/
  LICENSE                # MIT
  README.md, README.zh-TW.md
  docker-compose.yaml    # the four-container self-hosted stack (docs/deployment.md)
  docker-compose.shared-host.yaml # three containers for a host with its own PostgreSQL and TLS-passthrough router (docs/deployment.md § Shared host)
  .env.example           # the variables a compose deployment sets, with placeholders (docs/deployment.md)
  apps/
    api/                 # the backend: its own Rust workspace, nothing above it
      Cargo.toml         # workspace over crates/*
      Cargo.lock
      crates/
        kano-proxy-core/ # the library the server binary composes; its Cargo.toml version is the release version
          migrations/    # 0001_core_baseline.sql onward, tracked in core_migrations
          src/
            lib.rs       # what a composing binary imports
            app.rs       # AppState and its builder, build_router(AppState, Extensions), serve
            extensions.rs # the request-policy trait, the API-key identity, extra and shadowed routes — passed, never registered
            config.rs    # environment -> CoreConfig
            cache.rs     # the in-process TTL cache
            ids.rs       # id and timestamp helpers
            http/        # API error envelopes, CORS
            upstream/    # outbound HTTP transport (stubbed in tests)
            db/          # pool, migration runner, one query module per table or table family
            crypto/      # credential encryption, key hashing, session signing
            auth/        # sessions, Google OIDC, the usage notice, API keys
            routes/      # every HTTP surface: the LLM bases, the admin API, /cli/v1
            convert/     # protocol conversion between client and upstream wires
            proxy/       # dispatch, the candidate walk and the client-facing stream
            providers/   # claude-code, codex, grok, antigravity, opencode-go, the two BYO adapters and the CLI tunnel adapter; login/ has one sign-in flow per builtin provider
            routing/     # candidates -> facts -> strategy -> feedback: who to try, in what order
            pool/        # acquire, bench, sign-in state, credential persistence, the pool-extension contract
            tunnel/      # the in-process registry and WebSocket half of the CLI tunnel
            remote_control.rs # the in-process Remote Control registry and browser/CLI WebSocket relay
            catalog/     # the model list for one user's bound providers
            pricing/     # per-request cost estimation
            logging/     # request log rows and token usage capture
            maintenance/ # the daily sweep: retention, an optional extra sweep, then the price table refresh
            changelog/   # release notes cache and version comparison
            utils/       # model-id, group, custom-endpoint, URL, reasoning, audio and loop-guard helpers
        kano-proxy-api/  # the server: library kano_proxy_api + binary kano-proxy-api (docs/rust-server.md § The server crate)
          migrations/    # cloud_0001_baseline.sql onward, the Teams and App connect history, tracked in cloud_migrations
          src/
            main.rs      # the binary: core + team pool extension + team and connect routes + retention sweep
            lib.rs       # the library main.rs composes
            config.rs    # environment -> ServerConfig (CONNECT_APPS_JSON, PUBLIC_SITE)
            migrations.rs # the second history and the schema-upgrade tests
            teams/       # Teams: pool extension, limits and ledger, windows, storage, /api/team* (docs/teams.md)
            connect/     # App connect: codes, key exchange, /api/connect/* (docs/app-connect.md)
            http/        # error envelopes; the session, usage-notice and Origin gate
            maintenance/ # the team and connect retention sweep
            time_utils.rs # UTC calendar arithmetic in epoch ms
            test_support.rs # test only: a fresh database per test with both histories
    cli/                 # the kano-proxy CLI — its own crate and release pipeline
    web/                 # Vue + Vite, built to static files
      public/            # the brand mark (favicon.svg, favicon.ico) and robots.txt (the noindex header is nginx's, deploy/web/nginx.conf)
      src/
        main.ts          # the app: createWebApp with Teams, App connect and, when the public site is on, the public pages
        bootstrap.ts     # createWebApp: app, router and extension composition
        extensions.ts    # route, navigation, account-menu, settings-section and shell contracts and their injection
        teams/           # Teams: typed client, user-scoped state and cache, limit picker, members table, dialogs, the sharing switch (docs/teams.md § Web)
        connect/         # App connect: typed client for the authorize page
        public/          # the public pages: home, terms, privacy, their layout, routes and static HTML copies (docs/public-pages.md)
        pages/           # one component per page; TeamPage.vue, RemoteControlPage.vue and ConnectAuthorizePage.vue among them
        config/          # site.ts (contact address), operator.ts (the public-site switch and the operator, from VITE_ variables)
        i18n/            # the message catalog; copy.ts (Teams, App connect and public-page copy); legal.ts (Terms of Service and Privacy Notice)
        components/      # shared dialogs; ui/ the primitives; a page's or a dialog's own parts in a folder: groups/, overview/, providers/, access/, settings/, remote/
        router/, composables/, services/, types/
      tests/             # vitest, node environment (`pnpm test`); browser-team.mjs serves the Team page against fixture APIs for a browser check
      vite.config.ts     # dev proxy, the public-site checks and the static copies of the public pages
      package.json, pnpm-lock.yaml
    docs/                # the public documentation site — VitePress (docs/docs-site.md)
      .vitepress/        # site.ts (shared config), config.ts (the site), llms.ts (llms.txt), theme/
      pages/             # English pages and their Traditional Chinese twins under zh-TW/
      package.json, pnpm-lock.yaml
  deploy/                # one Dockerfile per service: api/, web/ (nginx.conf, public-origin.sh), caddy/ (Caddyfile, acme/auto.caddy, acme/tls-alpn.caddy)
  docs/                  # this documentation set
  scripts/               # install-cli.sh (the published CLI installer), ci/ (the CLI release's tap and bucket bump)
  .github/workflows/     # ci-api, ci-web, ci-cli, ci-images (push to main and PR, by changed path), cli-release (cli-v* Release)
  .rule                  # canonical repository guardrails
  AGENTS.md, CLAUDE.md   # symlinks to .rule
  .cursor/rules/kano-proxy.mdc # symlink to ../../.rule
  .local.example/        # committed templates for private operator data
  .local/                # gitignored: real DNS, host, deploy notes (not open-source)
  data/                  # gitignored: the database and certificates of a running stack
  backups/               # gitignored: database dumps and configuration copies
```

Every app owns its own manifest, lockfile and build, and nothing language-specific sits at the repository root. A Rust library lives under its workspace's `crates/`; a deployable binary is an app.

## Boundaries

- `routes/*` — HTTP only, thin. `routes/providers/` is the Providers page: `accounts.rs` the list with its usage and status dot, `login.rs` what every sign-in shares (the pending row, the reconnect guard, the encrypted account), `mod.rs` the writes to one account or pool.
- `convert/*` — protocol conversion only: requests and streams in, requests and streams out, with no account, adapter or route. `providers/*` and `proxy/*` both build on it, and it imports neither. `anthropic_sse` writes the Anthropic stream (events, block indices, usage objects) for every converter to that wire; when a block may open is each converter's own.
- `providers/*` — upstream transport + usage + OAuth specifics. An adapter imports nothing from `proxy/*`, `routing/*` or `routes/*`. What sets one provider apart is a method on `ProviderAdapter` (whether it converts Messages, runs the advisor tool, answers in Responses, takes an account switch), so the LLM routes and dispatch ask the adapter and never compare provider names. `providers/login/*` starts and completes a sign-in against the provider and returns the account to bind; it never touches the database. A client id or token URL that a sign-in and a refresh both use is defined once, in the adapter. The two custom-endpoint adapters are built fresh per request from a `custom_providers` row — never added to the static builtin registry.
- `proxy/*` — dispatch and streaming. `dispatch_walk` is the **only** candidate loop: it plans, acquires, fetches (first-byte timeout, one 529 retry), asks `routing/feedback` whether to fail over, cancels superseded upstream bodies, and returns a `WalkOutcome` (`NoAccount` / `Unavailable` / `Exhausted` / `FetchError` / `Cancelled` / `Response`) — it never decides who to try and never touches the client response. `dispatch` holds the two transports that turn an outcome into a client response: eager (walk runs inside the already-committed SSE stream, failures become terminal frames, one log row on close) and non-stream (walk runs first, HTTP status mirrors the outcome, `Retry-After` recomputed on exhaustion). Everything protocol-specific — SSE error/stall frames, JSON error envelopes, error-type extraction, usage sniffer/parser — lives behind the `Wire` interface (`wire_openai`, `wire_anthropic`); transports never branch on protocol. Audio transcriptions and the Anthropic→OpenAI conversion path are separate modules that reuse the walk, not copies of it. `safeguard` (auto mode's proxy-side classifier) and `advisor` (the advisor tool off `claude-code`: request rewrite, consultation, continuation) wrap the `/anthropic/v1/messages` route and call back into it for every upstream request they make, so routing, failover and logging stay the route's.
- `routing/*` — the single owner of account/target selection (docs/providers.md § Routing module): expand → flat candidate list, usability facts, ordering strategy, outcome penalties. Used identically by a group alias and a direct `provider/model` call.
- `pool/*` — bench, sign-in state (`sign_in.rs`) and credential persistence; provider-agnostic. `extension.rs` holds the **optional** `PoolExtension` contract a composing binary may pass to `AppStateBuilder::pool_extension` ([extensions.md](./extensions.md) § Pool extension) — the types plus the helpers every core reader shares (lease settlement, the shared custom-endpoint lookup, the borrower header filter); the core reaches the extension only through `AppState`, never as a module-level registry. With no pool extension, nothing is ever lent.
- `kano-proxy-api` `teams/*` — the one implementation of `PoolExtension`. `routes.rs` holds HTTP validation; `store.rs`, `limits.rs` and `windows.rs` hold storage, the reservation ledger and the limit windows. Shared authentication, credential encryption, providers, routing and protocol conversion stay in the core.
- `kano-proxy-api` `connect/*` — mints and deletes keys through the core's `db::keys` functions, inside its own transaction; it never writes `api_keys` rows itself.
- Vue: thin `App.vue`; logic in composables/services. A page or dialog keeps what its parts share (what is selected, what is open, save and delete) and splits the rest into the parts' folder under `components/`. `useRemoteSession` holds Remote Control's socket and transcript; `useTargetAccounts` holds what a group's targets can run on, one instance per open dialog. Pages render state and call client actions; only the server enforces team limits.
- `apps/docs` — content only. No calls to `/api/*`, no session awareness, no shared code with `apps/web` beyond being copied into its `dist/`. The one piece of script is the origin fill ([docs-site.md](./docs-site.md)).

## Composition

One repository, one server binary, one web app. The details of every seam, including the ones nothing here passes, are in [extensions.md](./extensions.md).

**Server.** The dependency direction is `kano-proxy-api` → `kano-proxy-core`; the core never imports the server crate, and the core never reads another user's rows except through the pool extension it is given. The `kano-proxy-core` crate exports `build_router`, `serve`, `AppState`, `CoreConfig`, `Extensions` and the extension traits (`RequestPolicy`, `PoolExtension`, and the row and candidate types their signatures name). `AppState::builder` takes an optional request policy, an optional pool extension, the tunnel registry, the service name and the terms date; `build_router` takes that state plus extra routes and shadowed core paths; `maintenance::retention::spawn_scheduler` takes an optional extra sweep. All are passed at composition time and carried per instance, so two routers built from the same source never see each other's. `serve` takes the router plus the state's tunnel registry (`state.tunnels()`), which it drains on the stop signal ([cli.md](./cli.md) § The tunnel registry, "Server restarts").

The server binary (`apps/api/crates/kano-proxy-api/src/main.rs`) passes the team pool extension, the terms date when `PUBLIC_SITE=true`, the team and connect routes and its retention sweep. It passes no request policy, no shadowed paths and no service name, so those seams keep the core's defaults: no policy, no core path served elsewhere, and `/health` reporting `kano-proxy`.

**Web.** `apps/web/src/main.ts` calls `createWebApp` (`bootstrap.ts`) with the Team route and sidebar entry, the `/connect/authorize` page and the Providers-row sharing switch, and, when `VITE_PUBLIC_SITE=true`, the public routes, the landing redirect, the sign-in footer links, the notice checkbox links and the account menu's Home entry. It passes no `settingsSections` and no `shell` options. Feature code imports what it needs straight from the app's own modules through the `@` alias (`@/services/api`, `@/composables`, `@/components/ui`); there is no package export.

Routes and sidebar items are passed when constructing the app. Extension route titles use `meta.title`; core routes retain catalog-backed `meta.titleKey`. Extension navigation icons are Vue components supplied by `main.ts`, so a new destination does not need a name in the shared icon registry. `WebExtensions.accountMenu` places destinations in the shell's account menu instead of the primary sidebar nav, using the same `{ name, to, label, icon }` shape as navigation items.
