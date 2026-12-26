# Testing

## Cost safety (hard rule)

Real upstream traffic is real money. **Never** debug, reproduce, bisect, or benchmark by sending real requests through the deployed proxy or directly to paid upstreams — verification is unit tests against a stubbed upstream transport (`MockTransport`). A live smoke test requires the operator's explicit per-instance approval and must be minimal (tiny prompt, `max_tokens` ≤ 32, no long-context/`[1M]` variants, never in a loop or size sweep). For production failures, use free evidence first: the `request_logs` table and the server's own logs.

## Layers

1. **Unit** — pure adapters (OpenAI↔Anthropic and Gemini↔OpenAI/Anthropic mapping, reasoning_effort map + custom-openai effort-rejection parsers / `nearest_reasoning_effort`, antigravity's 429 classifier, model parse, key hash).
2. **Pool** — acquire and bench against a throwaway database.
3. **Route** — the router built in-process and driven with real requests; the upstream transport is stubbed.
4. **Manual / local** — run the server against a local database and curl the OpenAI/Anthropic surfaces.
5. **No real secrets in CI** — fixtures only.

## Commands

The full check, run before every release:

```bash
cd apps/api  && cargo test --workspace && cargo clippy --workspace --all-targets -- -D warnings
cd apps/web  && pnpm install && pnpm test && pnpm build
cd apps/docs && pnpm install && pnpm build
cd apps/cli  && cargo test
```

`pnpm build` type-checks before it builds; `pnpm typecheck` does that part alone.

Database-backed tests connect to the throwaway PostgreSQL at `KANO_TEST_DATABASE_URL` (default `postgres://postgres:test@127.0.0.1:55432/postgres`; CI starts one there) and give each test its own database. Both crates of `apps/api` do this with their own helper on the same variable:

| Crate | Helper | Database name | Migrations applied |
|---|---|---|---|
| `kano-proxy-core` | `db::test_support` (`test_pool`, `test_pool_at`) | `kano_test_<secs>_<hex>` | the core history |
| `kano-proxy-api` | `test_support` (`test_pool`, `pool_at`) | `kano_test_server_<secs>_<hex>` | the core history, then the Teams and App connect history, the order the binary uses |

The name carries its creation time, so each helper drops its own leftovers from earlier runs once they are ten minutes old; `kano_test_%` matches both crates' databases for a manual cleanup.

When the test database is unreachable, a database test prints `skipping: no test database at KANO_TEST_DATABASE_URL` and returns, which counts as a **pass**. A green run without a database proves nothing about storage, so check a run's output for that line before trusting it.

**Speed.** Every database test creates a database and applies the migrations, so a throwaway server should not wait for the disk (`fsync`, `synchronous_commit` and `full_page_writes` off) or check passwords (`trust`). CI starts its PostgreSQL that way. `apps/api/Cargo.toml` also optimizes the few dependencies the tests spend their time in, even in a debug build.

Every app carries its own manifest and lockfile, so each one installs where it lives; there is no repository-wide `pnpm test`.

## CI

Each app has its own workflow, which runs on a push to `main` or a PR only when the paths it covers change, or by hand (`workflow_dispatch`). A change that touches none of them, such as one to `docs/` alone, starts no CI.

| Workflow | Runs when these change | What it does |
|---|---|---|
| `ci-api.yml` | `apps/api/` | `cargo test` and `clippy` for the workspace, with a PostgreSQL |
| `ci-web.yml` | `apps/web/`, `apps/docs/`, `deploy/web/nginx.conf` (a web test reads it) | The web tests, the web build with the public site off and once more with it on ([public-pages.md](./public-pages.md)), the docs build |
| `ci-cli.yml` | `apps/cli/` | `cargo test` on Linux, and a debug build for macOS arm64, Linux musl arm64 (through `cross`) and Windows x64 |
| `ci-images.yml` | `deploy/`, `.dockerignore` | The three deploy images (`deploy/api`, `deploy/web`, `deploy/caddy`), the web image once with the public site off and once on |

A workflow also runs when its own file changes. Two things are left to later steps on purpose:

- **Images.** A change in an app that breaks only its image, such as a dependency that needs a system library the build image lacks, shows when the image is built for a deploy, before anything is replaced. Run `ci-images.yml` by hand for a change like that.
- **CLI release targets.** macOS x64 and Linux musl x64, and the optimized release build of every target, are built only by `cli-release.yml` ([deployment.md](./deployment.md)).

The CLI tunnel protocol ([cli.md](./cli.md)) is tested at protocol level: the multiplexer is driven with in-memory frames, an end-to-end test drives a real WebSocket client against the registry, and the CLI's protocol and state modules carry their own unit tests. A local LLM is free, but the suite still never assumes one is running.

## Schema upgrades

A fresh database proves nothing about a deployed one. A migration is proven against the previously released schema holding existing rows in **both** histories ([database.md](./database.md) § Migrations), not only against an empty database. Use synthetic rows, never real user data.

**The deployed-schema test.** `migrations::tests::upgrading_the_deployed_schema_keeps_existing_rows_and_relationships` in `apps/api/crates/kano-proxy-api/src/migrations.rs` builds a database at the deployed schema of both histories (core through `DEPLOYED_CORE`, the second history through `DEPLOYED_SERVER`; `test_support::pool_at`), seeds a row in every table of both that a release still writes, and asserts before it upgrades that only the four retired billing tables, which `cloud_0007` emptied, are empty. It then upgrades the way the binary does, core first, with the binary's runner (`kano_proxy_core::db::migrate`), and asserts:

- exactly the pending migrations of each history apply;
- every existing row reads as before outside the columns the pending migrations add and the rewrites declared below, and no table is dropped;
- no constraint, index or trigger changes and no existing column changes or goes, except what the constants below declare;
- every foreign key is still validated (`pg_constraint.convalidated`);
- the behaviour that rides on the rows still holds: a member's pool walk gets the owner's lent row with the owner's per-account switches, a borrower's settings write reaches no lent row, a sign-in refusal on a lent row keeps it in the pool, an off share leaves the walk, and the team limit kinds stay what the CHECK admits;
- the cascades from `users`, `api_keys` and `upstream_accounts` reach exactly the `cloud_` rows that name them, and deleting a user works;
- a restart finds neither history pending.

Its constants describe the release under test:

| Constant | Meaning |
|---|---|
| `DEPLOYED_CORE`, `DEPLOYED_SERVER` | How many migrations of each history the deployed schema has: for 5.2.0 the official instance's, core 0014 and `cloud_0007`. The ones after them are pending and are the upgrade under test |
| `ADDED_COLUMNS` | The `(table, column)` pairs the pending migrations add; rows are compared without them |
| `ADDED_CONSTRAINTS` | Constraints the pending migrations add to existing tables |
| `ADDED_TABLES` | Tables the pending migrations create; each must start empty |
| `REWRITTEN_TABLES` | Tables whose rows the pending migrations change on purpose; the test asserts exactly what each holds instead of comparing it |

A new migration fails the test until these declare what it does and the test asserts its own semantics (defaults, backfills, changed behaviour). A migration meant to do more than add something fails on purpose: widen the check to what it should change, nothing more. Once the release that carries the migration has shipped, raise `DEPLOYED_CORE` and `DEPLOYED_SERVER` to the released schema and empty the other constants.

**The core's own upgrade tests.** `apps/api/crates/kano-proxy-core/src/db/mod.rs` has one test per core migration after the baseline, `upgrading_to_00NN_…`: it builds the schema just before that migration (`test_pool_at`), seeds the rows the migration touches, upgrades, asserts what the migration promises, and asserts that a restart applies nothing. A new core migration adds its own.

**A database that has only run the core.** `migrations::tests::a_core_only_database_with_users_accepts_the_whole_second_history` starts from the full core schema with users and their rows and no second history at all, then applies all seven second-history migrations. It asserts that only `cloud_` tables are added, all empty, that no core row, constraint, index, trigger or column changes, that every foreign key is validated, that a restart applies nothing, and that a user can still be deleted.

**The last public release.** v4.30.0 stops at core 0012 and has no second history, so the update to 5.0.0 crosses both. `migrations::tests::the_last_public_release_upgrades_through_both_histories` starts from that schema (`PUBLIC_RELEASE_CORE`) with users, an account, a session, a key and a group, and upgrades the way the binary does. It asserts that core 0013 to 0015 and then all seven second-history migrations apply, that every existing row reads as before outside the two columns the core adds (`PUBLIC_UPGRADE_COLUMNS`), that the only new tables are `mcp_connector_use` and the `cloud_` ones, all empty, that the one constraint added to an existing table is the group's MCP account (`PUBLIC_UPGRADE_CONSTRAINT`), that no existing index, trigger or column changes, that every foreign key is validated, that a restart applies nothing, and that the existing rows take the added columns' defaults and a user can still be deleted.

## Coding-agent smoke (manual)

```bash
export OPENAI_BASE_URL=http://127.0.0.1:8787/openai/v1
export OPENAI_API_KEY=sk-kano-proxy-...
# chat completions with tools + stream
```

Anthropic:

```bash
export ANTHROPIC_BASE_URL=http://127.0.0.1:8787/anthropic
export ANTHROPIC_API_KEY=sk-kano-proxy-...
```

## Dedicated test owner

Implementation may be split across agents; **one agent owns**:

- Keeping tests green
- Adding regression tests for adapter/cache/auth bugs
- Running the test suites after merges
