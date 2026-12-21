# Deploy notes (private)

Optional scratchpad for deploy progress. Copy to `.local/deploy-notes.md`.

## Server

| Item | Value |
|------|-------|
| Host label | (name only) |
| Checkout path | `<path to the repository checkout>` |
| Data directory | `./data/` in that checkout (database and certificates; back it up) |
| Compose file | `docker-compose.yaml` or `docker-compose.shared-host.yaml` (chosen by `COMPOSE_FILE` in `.env`) |
| Database server and router | With the shared-host file: which PostgreSQL server and which TLS router this instance uses (names only) |

## Checklist

- [ ] `.env` filled from `.env.example` on the server (secrets generated once and kept)
- [ ] DNS points at the server (see `dns.md`)
- [ ] Google OAuth production redirect registered
- [ ] Database dump in `backups/` before a release with a schema change
- [ ] `docker compose up -d --build`
- [ ] Smoke without model traffic: `/health`, sign-in, issue a key

## GitHub Actions

Set on the GitHub repo (not in git):

| Kind | Name | Used by |
|------|------|---------|
| secret | `TAP_PUSH_TOKEN` (optional) | `cli-release.yml`, to bump the Homebrew tap and Scoop bucket |

A `vX.Y.Z` Release deploys nothing; an instance is updated by hand from its checkout with `git pull && docker compose up -d --build` (docs/deployment.md § Updating).

The shared-host variables (`DATABASE_URL`, `DATABASE_NETWORK`, `PROXY_NETWORK`, `LOCAL_PORT`) take their real values in the server's `.env`, not in these notes.

## Notes

…
