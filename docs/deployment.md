# Deployment

kano-proxy runs as four containers on a machine you control: PostgreSQL, the API server, the web app, and Caddy in front for TLS and routing (`docker-compose.yaml`). A machine that already runs a PostgreSQL server and a TLS-passthrough router runs the last three only, from `docker-compose.shared-host.yaml` (§ Shared host). There is no managed platform and no external service in the request path.

| Service | What it is |
|---|---|
| `db` | PostgreSQL 17, data in `./data/postgres`. Not in the shared-host file |
| `api` | The server binary (`kano-proxy-api`): the `kano-proxy-core` library composed with Teams and App connect ([extensions.md](./extensions.md)). Applies its migrations at start (§ Migrations) and answers `/api/*`, `/openai/*`, `/anthropic/*`, `/g/*`, `/cli/v1/*` and `/health` |
| `web` | nginx serving the built SPA, the `/docs/` site, `/llms.txt` and, on an instance with the public site on, the static copies of the public pages ([public-pages.md](./public-pages.md)). No backend logic |
| `caddy` | The certificate, the security headers on every response (§ Security headers), then path routing to `api` or `web` |

## Quick start

```sh
git clone https://github.com/yufeng-kano/kano-proxy.git
cd kano-proxy
cp .env.example .env     # fill it in — see Configuration
docker compose up -d --build
```

Point `DOMAIN`'s DNS at the machine and open port 80 and 443 to it. Caddy obtains the certificate itself once the name resolves to the machine. The server applies its migrations at start, so an empty database is ready by the time it listens.

If you already run a reverse proxy, delete the `caddy` service and send `/api/*`, `/openai/*`, `/anthropic/*`, `/g/*`, `/cli/v1/*` and `/health` to the server on `:8787` and everything else to the web app on `:80` (`/cli/authorize` and `/connect/authorize` are pages of the web app and must stay with it, which the `/cli/v1/` and `/api/` prefixes leave alone). Neither container publishes a port in `docker-compose.yaml`: add `ports:` bound to `127.0.0.1`, or put your proxy on the stack's network. Do not buffer responses and allow long idle gaps: model streams and the CLI tunnel are long-lived connections. Have it hold a request for a while when the server does not answer, instead of failing it at once: while an update restarts the server, the CLI tunnels reconnect and clients keep calling, and a held request lands on the new process the moment it listens (the shipped Caddyfile holds up to 14 s with `lb_try_duration` and gives a last dial 3 s with `dial_timeout`; § What a deploy does to CLI tunnels). Keep the whole wait, the hold plus that last connection attempt, under 20 s, the CLI's token-refresh timeout: a refresh the proxy delivers after the CLI gave up on it rotates a token the CLI never receives, and the CLI's retry then revokes the device ([cli.md](./cli.md) § Device auth). A held request still fails when the stop and start together take longer than the hold. Without Caddy, set the security headers yourself (§ Security headers).

## Domains

One hostname serves both the UI and the API; that is the arrangement the app assumes. Public LLM bases and the admin "copy base URL" button use the page's origin, so neither the server nor the web app hard-codes a domain.

```text
APP_URL=https://<your-domain>
GOOGLE_REDIRECT_URI=https://<your-domain>/api/auth/callback
```

The same `<your-domain>/api/auth/callback` must be registered as an authorized redirect URI on the Google OAuth client.

### Private operator data (not in git)

Real hostnames, DNS tables, server names and deploy notes do not belong in this open documentation tree. Use the gitignored local folder:

```sh
cp -R .local.example .local
# edit .local/dns.md, .local/deploy-notes.md, …
```

## Configuration

Everything is environment variables in the root `.env`, read once at start. `.env.example` lists every variable a compose deployment sets. The rest are not yours to set there: `docker-compose.yaml` builds `DATABASE_URL` from the `POSTGRES_*` values (the shared-host file takes it from `.env` instead), the API image sets `LISTEN_ADDR`, and `WEB_DIST_DIR` only matters for a single-process run (§ Local development). These are the ones you must set:

| Variable | Meaning |
|---|---|
| `DOMAIN`, `ACME_EMAIL` | What Caddy serves and who the ACME CA contacts. The web container also reads `DOMAIN` at start to write the docs' canonical URLs, sitemap and llms.txt ([docs-site.md](./docs-site.md) § The real hostname) |
| `APP_URL`, `GOOGLE_REDIRECT_URI` | The public origin and the OAuth callback on it |
| `GOOGLE_CLIENT_ID`, `GOOGLE_CLIENT_SECRET` | The Google OAuth client that admin sign-in uses |
| `POSTGRES_USER`, `POSTGRES_PASSWORD`, `POSTGRES_DB` | The database `docker-compose.yaml` creates and the server connects to. Unused with the shared-host file |
| `SESSION_SECRET` | Signs session cookies. Changing it signs everyone out |
| `TOKEN_ENCRYPTION_KEY` | Encrypts stored upstream credentials. **Changing it makes every bound account permanently unreadable** |
| `CLI_TOKEN_SECRET` | Signs CLI access tokens ([cli.md](./cli.md)) |

Optional: provider OAuth client ids (unset uses the pinned defaults), the Antigravity client version pins `ANTIGRAVITY_CLIENT_VERSION`, `ANTIGRAVITY_CLIENT_BUILD` and `ANTIGRAVITY_HUB_VERSION` ([providers.md](./providers.md) § Antigravity), `GITHUB_REPO` and `GITHUB_TOKEN` for the in-app changelog ([changelog.md](./changelog.md)), `REQUEST_LOG_RETENTION_DAYS`, `UPSTREAM_FIRST_BYTE_TIMEOUT_MS`, `RUST_LOG`, and these:

| Variable | Meaning |
|---|---|
| `PUBLIC_SITE` | `true`, `false` or empty (off). On, it adds the home page, Terms of Service and Privacy Notice and names the two documents in the usage notice ([public-pages.md](./public-pages.md)). Read by the API at start and baked into the web image at build, and both refuse any other value. Rebuild after changing it (`docker compose up -d --build`). Turning it on or off changes the usage-notice version, so every user accepts the notice again |
| `OPERATOR_BRAND`, `OPERATOR_LEGAL_NAME` | Who the public pages name. Web build arguments, used only when `PUBLIC_SITE=true`, and then the build fails without either. They live in `.env` only, never in tracked files. Turning the public site on publishes the legal text in `apps/web/src/i18n/legal.ts`: replace it with your own first |
| `CONTACT_EMAIL` | The contact address the sign-in page and the public pages show. A web build argument; empty keeps the address committed in `apps/web/.env.production`, which is the official instance's, and with `PUBLIC_SITE=true` the web image build stops instead. Set your own: the Terms of Service and Privacy Notice name this address as the contact |
| `CONNECT_APPS_JSON` | The first-party apps that may obtain an API key through `/connect/authorize` ([app-connect.md](./app-connect.md) § Registered apps). Unset or empty turns App connect off. It holds each app's secret as a SHA-256 only. A malformed value stops the API at start with an error that names the entry and field (or the line and column) but never the value, so check `docker compose logs api` after changing it |
| `ACME_CHALLENGE` | How Caddy obtains the certificate: `auto` (Caddy's defaults, HTTP-01 and TLS-ALPN-01) or `tls-alpn` (HTTP-01 off, for a host whose port 80 does not reach Caddy). Defaults to `auto` in `docker-compose.yaml` and `tls-alpn` in the shared-host file. Any other value stops Caddy at start |

The API reads `.env` through `env_file` when its container is created, so after editing a value it reads, run `docker compose up -d api`; a plain restart keeps the old environment. Teams are always on and need no configuration ([teams.md](./teams.md)).

Generate the three secrets once and keep them somewhere you will not lose them:

```sh
openssl rand -hex 32     # SESSION_SECRET, CLI_TOKEN_SECRET
openssl rand -base64 32  # TOKEN_ENCRYPTION_KEY
```

### Secrets across deploys

`.env` on the server is the only place the secrets live, and these three carry over unchanged from one deploy to the next:

- `TOKEN_ENCRYPTION_KEY`: a changed key makes every stored upstream account permanently unreadable.
- `SESSION_SECRET`: a changed secret signs everyone out.
- `CLI_TOKEN_SECRET`: a changed secret invalidates every CLI access token, so each device refreshes. Refresh tokens are stored as SHA-256 hashes in `cli_devices`, independent of the secret, so the devices stay signed in.

## Shared host (`docker-compose.shared-host.yaml`)

For a machine that already runs, in other compose projects, a PostgreSQL server and a TLS-passthrough (SNI) router that owns ports 80 and 443. The file runs three containers, `api`, `web` and `caddy`, and publishes neither 80 nor 443. Caddy still terminates TLS and obtains its own certificate: the router forwards this site's TLS connections, still encrypted, to Caddy's port 443, and never decrypts anything.

Select it in `.env`, so every `docker compose` command in the checkout uses it:

| Variable | Meaning |
|---|---|
| `COMPOSE_FILE` | `docker-compose.shared-host.yaml` |
| `DATABASE_URL` | The PostgreSQL server on `DATABASE_NETWORK`. The database and its role exist beforehand; the server creates the tables, not the database |
| `DATABASE_NETWORK` | The existing external Docker network the PostgreSQL server is on. The API joins it |
| `PROXY_NETWORK` | The existing external Docker network the router is on. Caddy joins it under the alias `kano-proxy-caddy`, the name the router dials on port 443 |
| `LOCAL_PORT` | Where the API is published on the host's `127.0.0.1` (default `8787`), for checks from the host itself. Public traffic always goes through Caddy |

`DATABASE_URL`, `DATABASE_NETWORK` and `PROXY_NETWORK` are required: compose stops with a message naming the missing one. Their real values belong in `.env`; `.local/` notes may say where they come from.

The containers have fixed names, `kano-proxy-api`, `kano-proxy-web` and `kano-proxy-caddy`, and Caddy's upstreams are those names (`API_UPSTREAM`, `WEB_UPSTREAM`; the Caddyfile defaults them to `api:8787` and `web:80` for `docker-compose.yaml`). On a shared network another project's `api` or `web` could answer to the same short service name, while a container name is unique on the host. The router alias is prefixed for the same reason. A proxy in front of Caddy needs idle timeouts at least as long as Caddy's own 30 minutes, or quiet model streams and CLI tunnels are cut.

Every service sets `pull_policy: build`, so `docker compose up -d` rebuilds each image from the checked-out source before it recreates anything. An unchanged source is a cache hit and keeps the running container; a failed build stops `up` and leaves the running containers alone. The checkout is what runs: any later `up`, including the `up -d api` after an `.env` edit, builds whatever is checked out.

With `ACME_CHALLENGE=tls-alpn`, the default here, the certificate comes over TLS-ALPN-01 on the same 443 connection the router forwards, since HTTP-01 on port 80 never reaches Caddy. That mode configures one ACME issuer, which replaces Caddy's default issuer list; `auto` keeps the defaults.

Both compose files declare the project name `kano-proxy`, so they manage the same project: a host runs one of them, never both.

## Database

The database lives in `./data/postgres` (with the shared-host file, in the external PostgreSQL server) and the certificates in `./data/caddy`, both gitignored and kept out of every build context. Back those up; everything else is rebuildable from the repository. Database dumps and copies of configuration go in the gitignored `backups/` folder at the repository root.

## Migrations

The server binary applies its migrations at start, so an update needs no separate migration step. There are two histories, applied in this order ([database.md](./database.md) § Migrations):

1. the core's, `apps/api/crates/kano-proxy-core/migrations/`, recorded in `core_migrations`;
2. Teams and App connect's, `apps/api/crates/kano-proxy-api/migrations/`, recorded in `cloud_migrations`. Their tables reference core rows, so they come second.

Each file runs in its own transaction together with its history row, and the first failure stops the start. The two phases are not one transaction: when a file of the second history fails, the core migrations applied before it stay. Restarting a deployed version applies nothing. An application rollback does not reverse migrations (§ Rollback).

`0015_opencode_go_slug` makes room for the built-in OpenCode Go provider: a custom endpoint or CLI provider called `opencode-go` is renamed to `opencode-go-custom`, together with its account, its settings, its log rows and the group targets that name it ([database.md](./database.md) § `custom_providers`). A database without one is left as it is. An earlier build runs on the result unchanged.

`0016_group_launch_settings` adds three launch switches to every model group, with defaults that turn Chrome and Remote Control on for `kano-proxy agent launch claude-code` from CLI 2.15 on. An older CLI ignores them, and an earlier build runs on the result unchanged.

`cloud_0007_retire_billing_data` empties four tables of a retired billing feature, `cloud_requests`, `cloud_checkouts`, `cloud_subscriptions` and `cloud_payment_events`, and keeps them. Nothing in this repository reads or writes them. Only a database that earlier builds of the official instance ran holds rows there, and those builds still use the tables, so they stay for that instance's rollback; a later release drops them. On a database that only public releases migrated, the same start creates the four tables and empties them. Emptying them also lifts the block their foreign keys to `users`, which do not cascade, put on deleting a user. The truncation cannot be undone: where the rows matter, dump the four tables into `backups/` before the first start.

## Local development

```sh
# the API, against a Postgres you already have
cd apps/api
DATABASE_URL=postgres://… GOOGLE_CLIENT_ID=… cargo run -p kano-proxy-api

# the web app, in another terminal — it calls the API on 127.0.0.1:8787 (apps/web/.env.development)
cd apps/web && pnpm install && pnpm dev

# the documentation site
cd apps/docs && pnpm install && pnpm dev
```

Each app installs and builds where it lives; there is no repository-wide package manifest.

The server serves the built SPA itself when `WEB_DIST_DIR` points at it, which is useful for a single-process run. The compose stack does not use that: the web app is its own container so the two concerns cannot drift into one process.

## Verify before deploying

Run the full check in [testing.md](./testing.md) § Commands, with the throwaway test database that section describes; no test sends real upstream traffic. Check the run for the skip line that section names: without a reachable test database the database tests pass by skipping.

Then check that what users already hold keeps working on the new build: existing API keys, sessions, CLI devices and tunnels, and upstream credentials in the stored encrypted format. The upgrade tests start from schemas that instances really run, each holding rows: the deployed schema of both histories, and the last public release's, which has only the core's ([testing.md](./testing.md) § Schema upgrades). The persisted byte layouts are pinned by their own tests ([rust-server.md](./rust-server.md) § Persisted formats).

## Updating

```sh
git pull
docker compose up -d --build
```

The server migrates on the way up. Read the release notes before updating across a schema change, and take a database backup into `backups/` first.

The API image keeps cargo's registry and `target` in BuildKit cache mounts, so an update recompiles the workspace crates rather than every dependency. The cache lives in the build host's BuildKit store, not in the image; the first build on a host fills it. It only grows, so prune it occasionally, and whenever a stale artifact is suspected: `docker builder prune --filter type=exec.cachemount`.

## What a deploy does to CLI tunnels

Recreating the `api` container restarts the process that holds every CLI tunnel ([cli.md](./cli.md) § The tunnel registry, "Server restarts"). A CLI that handles the `1012` close code is back within about a second of the new process listening. On the way:

- Docker sends `SIGTERM` and waits its default 10 s. The API stops accepting connections and drains the tunnels: idle ones close at once with `1012 service_restart`, busy ones after their last request, and the rest at 8 s. No tunnel takes a new request meanwhile. A request for a tunnel the drain closed goes back to its client, with no failover and no bench; a provider whose CLI was already gone fails over as usual.
- Caddy holds every API request, the CLIs' reconnects included, for up to 14 s (`lb_try_duration` in `deploy/caddy/Caddyfile`) and hands it to the new process the moment it listens. A held request still gets a `502` when the old process's exit and the new one's start, migrations included, take longer than that. Keep the hold plus `dial_timeout` (3 s) under 20 s, the CLI's token-refresh timeout ([cli.md](./cli.md) § Device auth).
- The new process waits up to 10 s for each CLI before calling its provider offline. A CLI that does not handle `1012` reconnects on its normal backoff, which can take a minute, and exits if a token refresh came due while the API was down.

A deploy that also changes `deploy/caddy/` recreates Caddy, which drops every connection through it, tunnels included, without a `1012`. The CLIs then reconnect on their normal backoff.

## Rollback

A bad version rolls back by checking out the previous release and bringing the stack up with a rebuild:

```sh
git checkout vX.Y.Z
docker compose up -d --build
```

Once a fix is merged, return with `git switch main` and update as usual (§ Updating).

A release older than 5.0.0 has no `docker-compose.shared-host.yaml`: a shared-host install can only roll back to a release that ships it, since the older `docker-compose.yaml` runs its own database and publishes ports 80 and 443.

The database is not rolled back. The older binary's runner finds its own migrations recorded, applies nothing, and ignores the later ones; whether it runs correctly on the newer schema depends on what those migrations changed, which is what a release's rollback caveat states (§ Releases). `cloud_0007` only empties tables and keeps them, so an earlier build starts on the database as before. A build that still uses those four tables, as earlier builds of the official instance did, writes rows into them again while it runs, and a recorded migration does not run twice: after returning to a current release, empty them by hand with the statement in `cloud_0007_retire_billing_data.sql`, or their rows stay and block deleting the users they name. Do not restore a whole database over newer user activity without a separate recovery decision.

## Logs

- **Caddy** writes one access-log line per request to its container output: the client IP, time, method, path and status. The Caddyfile deletes the request and response headers and the `code` and `state` query parameters of OAuth callbacks and authorization URLs. Caddy's own redaction covers only `Authorization` and `Cookie`, while clients may send their API key in `x-api-key`, so headers are not logged at all.
- **nginx** keeps no access log: every request reaches it through Caddy, which already records it.
- **The API** writes its operational log lines through `tracing` (level from `RUST_LOG`): start-up and applied migrations, the retention sweeps, auth, pool and App connect events (app id, user id and outcome), and errors. Never prompts, completions, keys, codes or secrets ([logging.md](./logging.md)).

The compose files set no logging options, so Docker keeps container output with its default log driver until the container is recreated, which every deploy of a changed service does. The Privacy Notice of an instance with the public site on describes the access log ([public-pages.md](./public-pages.md)), so a change to what Caddy records changes `apps/web/src/i18n/legal.ts` too.

## Security headers

Caddy sets the security headers on every response (the SPA's, the docs', `/llms.txt`, the assets' and the API's) from one `header` block in `deploy/caddy/Caddyfile`. The block is deferred, so its values replace whatever nginx or the API sent and each header goes out once; it also drops `Server`. nginx sets none of them, and `server_tokens off` keeps its version out of the error pages it writes itself.

| Header | Value | Why |
|---|---|---|
| `Strict-Transport-Security` | `max-age=31536000` | HTTPS only, for this hostname. No `includeSubDomains`: the policy would reach every other name under `DOMAIN`, which an instance on a parent domain may still serve over plain HTTP. No `preload`, which commits the parent domain and is slow to undo |
| `Content-Security-Policy` | below | |
| `X-Frame-Options` | `DENY` | No page is meant to be framed, so a confirm button such as `/connect/authorize`'s Approve or `/cli/authorize`'s cannot be clickjacked ([app-connect.md](./app-connect.md) § Safety). Older browsers' form of `frame-ancestors 'none'` |
| `X-Content-Type-Options` | `nosniff` | Every file goes out with its declared type, never sniffed into script |
| `Referrer-Policy` | `strict-origin-when-cross-origin` | Another site sees the origin only, never a path or query of this one |
| `Permissions-Policy` | `camera=(), microphone=(), geolocation=(), payment=(), usb=()` | Features no page uses. The clipboard stays allowed: keys and commands are copied |

The policy, one line in the Caddyfile:

```text
default-src 'self'; script-src 'self' 'unsafe-inline'; style-src 'self' 'unsafe-inline';
img-src 'self' data: https://*.googleusercontent.com; font-src 'self' data:; connect-src 'self';
object-src 'none'; base-uri 'none'; form-action 'self'; frame-ancestors 'none'
```

- `script-src 'unsafe-inline'`: the SPA shell's inline script resolves the theme before the first paint, VitePress writes inline scripts into every docs page (the appearance check, and the page hash map, which changes with each build), and the public pages' static HTML carries one that marks JavaScript as running ([public-pages.md](./public-pages.md) § Without JavaScript). A hash list would break on the next build. Scripts still load from this origin only.
- `style-src 'unsafe-inline'`: the SPA shell's `<style>`, and `style` attributes on the static pages and in VitePress.
- `img-src`: `data:` is the favicon and the docs' icons, `https://*.googleusercontent.com` the signed-in user's Google picture.
- `font-src 'self' data:`: fonts load from this origin or inline.
- `connect-src 'self'`: the SPA and the docs search call only this origin. On API responses the headers change nothing for clients: a CSP governs the document it arrives with, and CORS is untouched.
- `object-src 'none'`, `base-uri 'none'`: no page embeds plugins or sets a `<base>`.
- `form-action 'self'`: no page submits a form natively. Sign-in, the usage notice, the CLI's authorize page and App connect's Approve are navigations or requests from script.
- `frame-ancestors 'none'`: the same rule as `X-Frame-Options` for current browsers.

## Releases

A published `vX.Y.Z` Release is the product's release. Nothing deploys from a push, a PR or a Release: this repository builds and verifies, and each operator updates their own instance (§ Updating). The official instance, [kano-proxy.yuufeng.com](https://kano-proxy.yuufeng.com), is deployed the same way, by hand from a checkout of this repository on the operator's server: `git pull`, then `docker compose up -d --build` (§ Updating). Its real host details live in the gitignored `.local/` (§ Private operator data).

Tags must match the `version` in `apps/api/crates/kano-proxy-core/Cargo.toml`, bumped, committed and pushed before tagging; the default bump is minor.

Release notes are hand-written and passed inline with `--notes`; never publish with `--generate-notes` alone. Those notes are the only thing the in-app `/changelog` page has to show, so write them for the operator, not for the diff. Release notes for a schema change state the rollback caveat: which migrations the release applies, and whether the previous release still runs on the migrated database (§ Rollback).

### CLI release (`cli-vX.Y.Z`, workflow `cli-release.yml`)

The `kano-proxy` CLI ([cli.md](./cli.md) § Distribution) ships to end users' machines and has nothing to do with which server build is live, so it carries **its own SemVer line** and its own tag prefix. Wire compatibility is the protocol's `proto` number, never a version comparison, so the two lines drift freely.

| Policy | Rule |
|--------|------|
| Tag | `cli-vMAJOR.MINOR.PATCH` (e.g. `cli-v1.2.0`) |
| Canonical version | `apps/cli/Cargo.toml` `version` (refresh the `kano-proxy` entry in `Cargo.lock` with `cargo update -p kano-proxy --offline` or a build) |
| Cadence | Only when the CLI changed. A server hotfix does not bump the CLI; a CLI fix does not deploy the server |
| `gh release create … --latest=false` | **Required.** GitHub's `releases/latest` must keep pointing at the product release — the `/changelog` page and anyone reading `latest` expect a `v…` tag there. The CLI's own channels never read `latest` (below) |

Steps, mirroring the product flow: bump `Cargo.toml` (+ `Cargo.lock`), commit, push, then

```sh
gh release create cli-v1.0.1 --title cli-v1.0.1 --latest=false --notes '<what changed for CLI users>'
```

On publish, `cli-release.yml`:

1. **`check`** — tag == `Cargo.toml` (fails the run before any build), then `cargo test`.
2. **`build`** matrix, `needs: check`: `aarch64-apple-darwin` + `x86_64-apple-darwin` (macOS runner), `x86_64-unknown-linux-musl` + `aarch64-unknown-linux-musl` (Linux runner, `cross`), `x86_64-pc-windows-msvc` (Windows runner). Packages `kano-proxy-<version>-<target>.tar.gz` (`.zip` for Windows).
3. **`publish`** — one `SHA256SUMS` over all archives, attached to the Release with the archives; then bumps the Homebrew formula (`yufeng-kano/homebrew-tap`) and Scoop manifest (`yufeng-kano/scoop-bucket`) to the new version + checksums with `TAP_PUSH_TOKEN` (skipped with a warning when the secret is absent; re-run the job after adding it).

**The assets land minutes after the Release is published**, and a failed build leaves a `cli-v…` Release with no assets at all. The install channels are built to tolerate both: `kano-proxy update` and `scripts/install-cli.sh` list recent releases and take the **newest `cli-v` release that actually carries this platform's archive**, so during the build window (or after a failed one) they keep serving the previous release instead of erroring. Homebrew/Scoop only move when the bump step runs, which is after the assets exist.

The release notes on a `cli-v` Release are for CLI users on GitHub; the `/changelog` page skips `cli-v` tags entirely ([changelog.md](./changelog.md)).

CI (`ci-cli.yml`, on a push to `main` or a PR that changes `apps/cli/`) runs `cargo test` and builds the CLI on each operating system it ships for. It covers one architecture per system beyond the test job's Linux x64, so a failure specific to macOS x64 or Linux musl x64, or to the release profile, first shows in `cli-release.yml`'s `build` job ([testing.md](./testing.md) § CI).
