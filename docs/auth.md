# Auth

## Admin UI — Google OIDC

- **No password login.**
- Flow: Authorization Code + PKCE.
- Session: HTTP-only cookie (`kano-proxy_session`), HMAC-signed with `SESSION_SECRET`. The `Secure` attribute is set whenever the request that issued it was HTTPS — `create_session(state, user_id, secure)` and `logout_cookie(secure)` take an explicit flag; the callback and logout routes derive it with `is_secure_request` (the request's own scheme, or `x-forwarded-proto` behind a reverse proxy) — so local HTTP dev still gets a working cookie while production (always HTTPS) gets `Secure`.
- Cookie signature verification (`load_session_user` → `crypto::session::verified_session_id`) uses a constant-time comparison (`crypto::timing_safe_equal`), so response timing cannot be used to guess the HMAC byte-by-byte.
- **A session that ends while the web app is open.** Any API call except `GET /api/auth/me` that answers `401` loads `/login?redirect=<current path>` in place of the current page, so signing in again returns to it. A page never shows the `401` as a failed load. `/login` opened while signed in forwards to its `?redirect=`, or to Overview. A session the server could not read (a database error) answers `500`, never `401`, so a brief fault does not take a signed-in user off an open page. During the first load, a `me` that fails still lands on `/login`, with the error shown.
- CSRF: state param on OAuth; same-site cookies for mutating `/api/*`.

### Config placeholders (never commit real values)

```text
GOOGLE_CLIENT_ID=
GOOGLE_CLIENT_SECRET=
GOOGLE_REDIRECT_URI=https://<your-domain>/api/auth/callback
SESSION_SECRET=
```

Local:

```text
GOOGLE_REDIRECT_URI=http://127.0.0.1:8787/api/auth/callback
```

### Routes

| Method | Path | Notes |
|--------|------|-------|
| GET | `/api/auth/login` | Redirect to Google |
| GET | `/api/auth/callback` | Exchange code, create session, 302 to `APP_URL/` |
| POST | `/api/auth/logout` | Clear session |
| GET | `/api/auth/me` | Current user profile and usage-notice status |
| POST | `/api/auth/notice` | Accept the current usage notice (§ Usage notice) |

Anyone with a Google account may register on first login (insert user row).

The callback redirects to the SPA root (`APP_URL/`), not to a specific page: landing on bare `/` is what lets the app restore the route the user was last on instead of dropping everyone on one fixed page (see [admin-ui.md](./admin-ui.md) § View preferences). Never leave the user on an API path — that is an API, not a UI.

### Usage notice

A signed-in user accepts the usage notice before any other session route answers ([product.md](./product.md) § Usage notice, operator decision 2026-11-02). The text lives in the web catalog (`notice.*`, [admin-ui.md](./admin-ui.md) § Usage notice page); the server only knows its version.

- **Version.** `USAGE_NOTICE_DATE` in `auth/notice.rs` is the date of the notice's current text, `YYYY-MM-DD`. Change it in the same commit that changes the text. A composing binary may pass a terms date with `AppStateBuilder::terms_date`, also `YYYY-MM-DD`; a malformed date stops the server at start ([extensions.md](./extensions.md) § Usage notice). The server binary passes one only on an instance with the public site on (`PUBLIC_SITE=true`): `TERMS_DATE` in `apps/api/crates/kano-proxy-api/src/main.rs`, the date of its Terms of Service and Privacy Notice ([public-pages.md](./public-pages.md) § Usage notice). The version is then `<notice date>+<terms date>`, otherwise the notice date alone. Changing either date, or turning the public site on or off, asks every user to accept again.
- **Record.** Accepting sets `users.notice_version` and `users.notice_accepted_at`, and adds a row to `notice_acceptances`, which keeps every version a user accepted and when ([database.md](./database.md)). Users who existed before the notice have no version, so they accept at their next web sign-in.
- **Gate.** The `SessionUser` extractor answers `403 {"error":"notice_required"}` when the user's `notice_version` is not the current version. Every route that takes `SessionUser` sits behind it. The team and App connect session routes the server binary adds (`/api/team/…`, `/api/connect/clients/:id`, `/api/connect/approve`) do not take the extractor; they go through the server crate's own guard (`apps/api/crates/kano-proxy-api/src/http/guard.rs`), which answers the same `403 {"error":"notice_required"}` and also checks `Origin` on every non-`GET` ([teams.md](./teams.md) § HTTP, [app-connect.md](./app-connect.md) § Flow). `UngatedSessionUser` skips the check and is used only by `/api/auth/notice`; `MaybeSessionUser` (`/api/auth/me`) never rejects. Sign-in, the callback and logout read no session user at all.
- **Not gated.** API keys, CLI device tokens and the model routes (`/openai`, `/anthropic`, `/g/…`, `/cli/v1`) do not look at the notice. A key issued before the notice keeps working (operator decision 2026-11-02). Creating keys on the Access page, approving a new CLI device and connecting subscription accounts go through session routes, so a user who has not accepted cannot do them. A CLI device approved earlier keeps its token, so it can still mint its own keys and register local providers through `/cli/v1`.
- **Removing waits too.** Revoking keys and devices, removing accounts and the team actions (leaving a team, withdrawing a share) are session routes as well, so they also answer `403` until the user accepts. A user who will not accept signs out and asks the operator to revoke or delete for them.
- **`GET /api/auth/me`** answers `{ user, notice }` when signed in. `notice` is `{ version, updated, accepted }`: `version` as above, `updated` the later of the two dates (what the page prints), `accepted` whether the user's stored version equals `version`.
- **`POST /api/auth/notice`** takes `{ "version": "<version>" }`, the version the page showed. No session: `401`. A version other than the current one: `409 {"error":"notice_changed"}`, so a page left open across a change never accepts text the user did not see. Accepting the version already accepted writes nothing. Answers `{ notice }` as in `me`.

## CORS

- `/api/*` (session-cookie-authenticated admin JSON): origin-locked to `APP_URL`'s origin, `credentials: true` — only the admin SPA can make cookie-authenticated cross-origin requests. A request whose `Origin` does not match `APP_URL` gets no `Access-Control-Allow-Origin` header at all (browser blocks it), never a wildcard.
- `/openai/*`, `/anthropic/*`, `/g/*`, `/health`: permissive CORS (any origin), **no credentials**. Browser-based clients that authenticate with a project API key (never the session cookie) must be able to call these from any origin.
- `/cli/v1/*`: no CORS layer at all — the CLI is its only caller (§ CLI devices and providers).
- Sessions are loaded by the session extractors (`SessionUser`, `UngatedSessionUser`, `MaybeSessionUser`) on the routes that take them, not by a per-path middleware; only the CORS policy differs by path.

## Client API keys

- Created in admin UI; **plaintext shown once**.
- Format `sk-kano-proxy-` + base64url of 24 random bytes. Stored as **hash only** (hex SHA-256 of the full key) + its first 20 characters for display (`sk-kano-proxy-xxxxxx`).
- No TTL; delete to revoke.
- Multiple keys per user.
- A key minted by the CLI (`POST /cli/v1/keys`, [cli.md](./cli.md) § Keys and groups) carries `device_id`, the `cli_devices` row that minted it — `NULL` for keys created here. The column is `ON DELETE CASCADE`: revoking the device deletes those keys, from the Access page or from `kano-proxy logout`. The device can revoke only its own keys; the Access page revokes any.
- LLM requests resolve `key → user_id` then use **that user’s** pools only.
- The database functions that mint and revoke a key (`db::keys::create_key`, `create_key_for_device`, `delete_key`) take any sqlx Postgres executor: the pool, a connection, or the caller's open transaction. A caller can therefore mint or revoke a key atomically with its own rows: App connect mints an app's key and revokes the one it replaces in one transaction with its own record ([app-connect.md](./app-connect.md) § One key per user and app). A key minted in a transaction that rolls back never existed and never authenticates; it exists and authenticates only once that transaction commits.
- Optional per-key **spend limit** (`spend_limit` USD + `spend_limit_interval` `daily|weekly|monthly|total` + `spend_limit_include_oauth`): enforced in the API-key auth middleware; at/over the window's estimated spend the LLM surfaces return **429** `spend_limit_exceeded` (Anthropic surface: `rate_limit_error`) before any upstream call. See [pricing.md](./pricing.md).

### Management routes (session required)

| Method | Path | Notes |
|--------|------|-------|
| GET | `/api/keys` | Each key carries its limit fields plus `window_spend` (estimated USD already spent in the current window), and `device_id` / `device_name` (the CLI device that minted it, both `null` for a key created here) |
| POST | `/api/keys` | Body `{name?, spend_limit?, spend_limit_interval?, spend_limit_include_oauth?}`; plaintext key in the response, once |
| PATCH | `/api/keys/:id` | Update `{name?, spend_limit?, spend_limit_interval?, spend_limit_include_oauth?}`; `spend_limit: null` clears the limit |
| DELETE | `/api/keys/:id` | Revoke |
| GET | `/api/mcp-connector-use` | The caller's `mcp_connector_use` rows, newest last call first, at most 200: `{rows: [{server_id, server_name, api_key_name, key_live, device_name, account_label, calls, failures, first_used_at, last_used_at}]}`. `key_live` = the key still exists (a launch key that outlived its session reads `true`). Key, device and account ids are never returned ([mcp-connectors.md](./mcp-connectors.md) § What is recorded) |
| GET | `/api/models` | The catalog, `{object: "list", data: [{id, provider, upstream, display_name, owned_by}], providers: [{provider, error}]}`; `?refresh=true` bypasses the one-hour per-provider cache |
| GET | `/api/usage/summary` | Aggregated `request_logs` for the dashboard: `?from=` ISO (required, else 400 `invalid_from`), `?to=` ISO (default now; unparsable is 400 `invalid_to`), `from <= to` (else 400 `invalid_range`) and at most 366 days apart (else 400 `range_too_large`); `?grain=hour|day` (default `hour` for a span of up to 36 hours, else `day`; anything else is 400 `invalid_grain`) and `?offset=` (bucket calendar, minutes east of UTC, whole number within ±840, default 0, else 400 `invalid_offset`). `models[]` is per **(provider, model)** — no account/alias dimension (see [admin-ui.md](./admin-ui.md) § Series shape) |
| GET | `/api/logs` | Newest-first `request_logs` rows for the caller; `?limit=` (1–100, default 50, else 400 `invalid_limit`), `?cursor=` opaque keyset over `(created_at, id)` (400 `invalid_cursor` when it does not decode), `?provider=` exact slug, `?errors=1` (`error_code` set or `status_code >= 400`), `?model=` exact canonical `provider/model`, `?group=` exact `group_name` or `?direct=1` (no group; combining it with `?group=` is a 400 `invalid_filter`). Returns `{rows, next_cursor}`; rows carry read-time `account_label` / `api_key_name` + `api_key_removed` (the `api_keys` id is resolved server-side and never returned — see [admin-ui.md](./admin-ui.md) § Logs page), derived `usage_type` (`oauth` = builtin provider, `api` = anything else), and read-time cost fill for `NULL` `cost` |
| GET | `/api/logs/facets` | What the Logs pickers count: `?from=` & `?to=` ISO bounds (required, `from <= to`, else 400 `invalid_range`; at most 48 hours apart, else 400 `range_too_large`, since the pickers count one local day and the rows are tallied in memory). Returns `{providers: [{provider, requests, cost}], models: [{provider, model, requests, cost}], groups: [{group_name, requests, cost, models}], direct: {requests, cost}}`, each list ordered by requests desc; `cost` is the read-time-filled sum, `null` when no row in it is priced; a group's `models` are its distinct targets in the range, most-used first. No provider or errors filter: the client narrows |
| GET | `/api/logs/export` | Streams every row matching `?from=` & `?to=` (required ISO bounds, `from <= to`, else 400 `invalid_range`; at most 366 days apart, else 400 `range_too_large`) and the optional `provider` / `model` / `group` / `direct` / `errors` filters above, newest first, as a download. `?format=` is required: `csv` (UTF-8 with BOM, CRLF, RFC 4180 quoting; a text cell starting with `=`, `+`, `-`, `@`, a tab or a carriage return gets a leading `'`; times as local ISO 8601 using `?offset=` minutes east of UTC, ±840, default 0; the one offset applies to every row, and each cell carries it, so a row across a DST change keeps its exact instant but shows the export-time offset) or `json` (one array of objects, `time` as the stored UTC `created_at`, raw numbers); anything else is 400 `invalid_format`. `?columns=` a comma list of field keys in output order, default every field: `time`, `id`, `provider`, `model`, `group`, `account`, `account_id`, `api_key`, `type`, `status`, `upstream_status`, `error_code`, `input_tokens`, `cache_read_tokens`, `cache_write_tokens`, `output_tokens`, `cost`, `latency_ms`; an unknown, repeated or empty key is a 400 `invalid_columns`. Names resolve exactly as in `/api/logs`, and the `api_keys` id never appears. `Content-Disposition: attachment; filename="kano-proxy-logs-<from date>-<to date>.<csv|json>"`, `Cache-Control: no-store`. Read in keyset batches of 500, so memory does not grow with the range |

## Upstream OAuth (account binding)

The public OAuth client ids default to the well-known CLI ones (`CLAUDE_CODE_OAUTH_CLIENT_ID`, `CODEX_OAUTH_CLIENT_ID`, `GROK_OAUTH_CLIENT_ID`, `OPENCODE_OAUTH_CLIENT_ID` override them; Antigravity has no default, below). Credentials are encrypted at rest with `TOKEN_ENCRYPTION_KEY` (§ Encryption).

### Claude Code

- **PKCE S256 required** (`code_challenge` / `code_verifier`).
- Browser authorize → user pastes `code#state` from Anthropic callback page.
- Token exchange must send `code_verifier`.
- Store access + refresh; multi-account pool.
- Scope: `org:create_api_key user:profile user:inference user:mcp_servers`. `user:mcp_servers` (added 2026-12-05) lets a group's MCP account list and call its claude.ai connectors ([mcp-connectors.md](./mcp-connectors.md)); an account bound earlier gets it from **Sign in again** on its Providers row.

### Codex

**Device code flow only.** There is no browser-redirect flow: the public OpenAI client's only registered redirect is `http://localhost:1455/auth/callback` — unchangeable, and nothing listens there when the proxy runs the flow, so it would leave the user copying a dead URL out of the address bar. Device code needs no redirect the proxy can serve, so the dialog matches Grok's: show a code, wait.

- Endpoints (OpenAI-specific, **not** RFC 8628 `/oauth/device/code` — that path sits behind a bot challenge):
  - start: `POST https://auth.openai.com/api/accounts/deviceauth/usercode`
  - poll: `POST https://auth.openai.com/api/accounts/deviceauth/token`
  - exchange: `POST https://auth.openai.com/oauth/token`
- **The two `deviceauth` endpoints take JSON, not form encoding.** A `application/x-www-form-urlencoded` body is rejected `400 model_attributes_type` ("Input should be a valid dictionary or object") — which surfaces every sign-in attempt as "Couldn't start sign-in". Only the final `/oauth/token` exchange is form-encoded, per ordinary OAuth.
- Start request body is `{client_id}`. The response carries **`device_auth_id`** (not `device_code`), `user_code`, `interval` (a *string* in practice — coerce), and `expires_at`. It carries **no verification URI**: the proxy supplies `https://auth.openai.com/codex/device`, the page the CLI prints, and the user types the code there. Do not synthesize a prefilled `verification_uri_complete` — no such parameter is documented and a wrong one lands the user on a confusing page.
- Poll request body is `{device_auth_id, user_code}` — **both fields**; omitting `user_code` is a hard `400 Field required`. While the user has not approved, the endpoint answers `403` with `code: "deviceauth_authorization_pending"` inside a nested `error` object (so the RFC 8628 top-level `error: "authorization_pending"` string is absent — treat `403`/`404` as pending). On approval it returns `authorization_code` **and `code_verifier`**.
- **PKCE is server-side in this flow.** OpenAI generates the challenge/verifier pair and hands the verifier back in the poll response; the proxy generates nothing and sends no `code_challenge` at start. The exchange sends that server-issued `code_verifier` with `redirect_uri=https://auth.openai.com/deviceauth/callback` (a fixed protocol constant here, not a page anyone visits). A proxy-generated verifier cannot match the server's challenge and fails the exchange.
- Same `client_id` as the CLI (`CODEX_OAUTH_CLIENT_ID` overrides); the tokens are ordinary OAuth tokens, so `providers/codex.rs` refreshes them like any other.
- These endpoints are undocumented by OpenAI and may change without notice. Device sign-in must also be permitted in the user's ChatGPT security settings — a persistent poll rejection there is a user-side setting, not a proxy bug.

### Grok

- Device-code flow in admin UI (poll until complete).
- Multi-account store (extend beyond single-token local tools).

### OpenCode Go

Device-code flow against OpenCode Console, the one OpenCode's own client uses (`anomalyco/opencode`, `packages/core/src/plugin/provider/opencode.ts`, read 2026-12-25). Every body is JSON, not form-encoded.

- Start: `POST https://opencode.ai/console/auth/device/code` with `{client_id, supports_org_scope: true}`. The answer carries `device_code`, `user_code`, `verification_uri_complete`, `expires_in` and `interval`. `supports_org_scope` lets the user pick a workspace on the approval page.
- `verification_uri_complete` may be relative, so it is resolved against `https://opencode.ai/console/`. The browser is sent there, so a result that is not `https` on `opencode.ai` fails the start with `502`.
- Poll: `POST https://opencode.ai/console/auth/device/token` with `{grant_type: "urn:ietf:params:oauth:grant-type:device_code", device_code, client_id}`. While the user has not approved it answers `authorization_pending`, or `slow_down`, which asks for five more seconds between polls. `access_denied` and `expired_token` are final: the pending login row is dropped and the dialog stops polling.
- Tokens: `access_token` is the Bearer token for the models, with `refresh_token`, `expires_in` and, when a workspace was picked, `org_id`.
- Refresh: the same token endpoint with `{grant_type: "refresh_token", refresh_token, client_id}`. **The refresh token rotates**, so the new one is stored in the same write as the access token. `400 invalid_grant` means the sign-in is over.
- Identity: `GET https://opencode.ai/console/api/user` (`{id, email}`) for the label, `GET https://opencode.ai/console/api/orgs` (`[{id, name}]`) for the workspace. The workspace is the one `org_id` names; without an `org_id`, the first by name, as OpenCode's client picks it. Its id is stored as the account id, its name in `account_meta_json.org_name`. A failure of either read does not lose the tokens the user just approved: the account is bound without that fact. A reconnect is the exception: when no workspace can be named, it answers `502` and leaves the row as it was, since the guard below has nothing to compare and the row's requests would stop naming their workspace.
- Two workspaces of one login are two subscriptions, so the row is labelled `<email> (<workspace>)` when both are known, here and wherever accounts are listed, and a reconnect must come back to the same workspace (the identity guard compares the account id, § Management routes).

The client id defaults to the one OpenCode's client sends (`opencode-cli`), like the other well-known CLI ids. `OPENCODE_OAUTH_CLIENT_ID` replaces it, for an operator who has an id of their own from OpenCode. A workspace API key works too, pasted through the manual step (`accounts/import` below): it is stored without a refresh token and never refreshed.

### Antigravity

Plain Google OAuth 2.0 authorization code flow with a **confidential** client. No PKCE — the client secret is required on the code exchange *and* on every refresh.

- Authorize `https://accounts.google.com/o/oauth2/v2/auth` with `response_type=code`, `access_type=offline`, `prompt=consent`, `state`.
- Token `https://oauth2.googleapis.com/token`, form-encoded, `client_id` + `client_secret` on both `authorization_code` and `refresh_token` grants. Google does **not** rotate the refresh token on this grant and omits it from the refresh response — keep the stored one rather than nulling it.
- Scopes: `cloud-platform`, `userinfo.email`, `userinfo.profile`, `cclog`, `experimentsandconfigs`.
- Identity: `GET https://www.googleapis.com/oauth2/v2/userinfo?alt=json` for the account label.
- Refresh goes through the same per-account CAS single-flight every other provider uses ([providers.md](./providers.md) § OAuth refresh single-flight); the token endpoint is never called straight from a request path.

**The redirect URI cannot be this proxy — verified, not assumed.** The client's only registered redirect is `http://localhost:51121/oauth-callback`. Probed 2026-08-22 with the same client id and an arbitrary `https://…` redirect, Google's authorize endpoint 302s to its error page with `invalid_request` and the text *"You can't sign in to this app because it doesn't comply with Google's OAuth 2.0 policy for keeping apps secure"*, naming the rejected `redirect_uri`. Registering our own is not possible either — the client belongs to Google, not to this project.

So the flow is authorize-then-paste, like Claude Code: the user approves, the browser lands on a localhost address nothing is serving and shows a connection error, and they paste that whole URL (or just its `code` value) back into the dialog. `state` is carried in the URL and checked against the stored `oauth_login_states` row; a **bare code carries no state**, so that paste form has no CSRF binding of its own and is accepted only because the login row it completes is already session-scoped and single-use. The admin dialog tells the user the error page is expected — otherwise it reads as a failed sign-in.

After the exchange, login resolves the account's CloudCode project once (`v1internal:loadCodeAssist`, falling back to `v1internal:onboardUser`) and stores the project id **inside the encrypted credential payload** (the tier is recorded as the account's `plan_type` meta) — no new column, and nothing on the dispatch path pays for that lookup. A bootstrap failure does not lose the tokens the user just approved: the account is bound anyway and the adapter retries the bootstrap on first use.

**The credential pair is not in this repo, and the provider is off until an operator supplies one.** `ANTIGRAVITY_OAUTH_CLIENT_ID` and `ANTIGRAVITY_OAUTH_CLIENT_SECRET` have **no built-in default** — with either unset, `POST /api/providers/antigravity/login` answers `400` naming the two variables instead of starting a flow that cannot finish, and the refresh path declines rather than burning a refresh token on a call that must fail. This differs from the other providers, whose well-known CLI client ids are plain public identifiers with no secret attached.

Two reasons, and the second is the load-bearing one:

1. **Committing an OAuth client secret is forbidden here** regardless of how public it already is (see the project rules). GitHub's own push protection blocks it too.
2. **The obvious pair is Google's, not ours.** The credential the Antigravity desktop app ships with (mirrored in CLIProxyAPI `internal/auth/antigravity/constants.go`) is extractable from a distributed binary, so it is not confidential in any meaningful sense — but it is still Google's credential, and using it to reach the CloudCode API from something that is not Antigravity is very likely outside Google's terms for that client and for the AI Pro / Ultra subscription. Making the operator paste it in is what puts that decision, and its consequences, with the person who owns the deployment.

The endpoints themselves are undocumented and may change or be closed without notice. An operator with their own registered Google OAuth client can use it instead — but note the redirect constraint above applies to whatever client is configured: a client of your own can register a redirect you control, in which case the paste step is still what this proxy implements, and a hosted-callback flow would be a separate change.

### Management routes (session required)

| Method | Path |
|--------|------|
| GET | `/api/providers/:provider/accounts` (`?refresh=true` bypasses the 2 min usage cache) |
| PATCH | `/api/providers/:provider` |
| POST | `/api/providers/:provider/login` |
| POST | `/api/providers/:provider/login/:id/complete` |
| PUT | `/api/providers/:provider/accounts/order` |
| POST | `/api/providers/:provider/accounts/:id/unpause` |
| PATCH | `/api/providers/:provider/accounts/:id` |
| DELETE | `/api/providers/:provider/accounts/:id` |
| POST | `/api/providers/:provider/accounts/import` |

`:provider` ∈ `claude-code` | `codex` | `grok` | `antigravity` | `opencode-go` (anything else is `400 invalid provider`; the one exception is the account write below). `accounts/import` is a manual credential-ingest route (bootstrapping / tests) — same shape as a completed OAuth login, but the caller supplies `access_token` (and optional `refresh_token` / `expires_at` / `account_id` / `email` / `label` / `client_id` / `token_endpoint`) directly instead of running the OAuth dance; it answers `{ok: true, id}`.

`POST /api/providers/:provider/login` takes an optional JSON body `{account_id}`. Without it (empty body, or no `account_id`) the flow binds a **new** account. With it, the same OAuth flow **reconnects an existing row** — the fix for a row whose refresh token died (`status: "reauth"`, [providers.md](./providers.md) § Usage cache):

- Start: the id must be the caller's own row for that `:provider`, else `404 {"error":"not found"}`; a row *shared with* the caller is `403 {"error":"forbidden"}` (the same rule as rename/unpause/delete). A non-string `account_id` is `400`. Checked before any upstream call. The id rides in the pending `oauth_login_states` payload as `reconnect_account_id`; the start response is unchanged.
- Complete: after the token exchange, the row is reloaded by `(user_id, id)`. Gone (or its provider changed) → `404 {"error":"account was removed; add it again"}`.
- **Identity guard.** When the row has a stored `external_account_id` and the login returned one, they must match. When the stored `account_meta_json.email` and the login's email are both known, they must match case-insensitively. Either mismatch → `409 {"error":"Signed in as <new>, but this row is <old>. Sign in with <old>, or use Add account for a different account."}` and the row is untouched. Neither identity known → allowed.
- On success one `UPDATE … WHERE user_id = ? AND id = ?` replaces, in place: `encrypted_payload`, `label`, `external_account_id` (`COALESCE(new, old)`), and `account_meta_json` (the stored object with the login's non-null keys merged over it, so plan facts the login does not return survive). It nulls the bench (`bench_until`, `bench_reason`, `bench_scopes_json`), the usage cache (`usage_snapshot_json`, `usage_fetched_at`, `usage_fetching_at`, so the next list read fetches fresh usage and recomputes the status), `refreshing_at` (an in-flight refresh then fails its compare-and-release instead of overwriting the new credential, or recording its failure against it) and the recorded sign-in state (`refresh_failure_json`, `sign_in_rejected_at`, [providers.md](./providers.md) § Sign-in state). `id`, `priority`, `custom_label` and `created_at` are kept, so group pins on `model_group_models.account_id` keep working. Response `{ok: true, token_id: <same id>, label, reconnected: true}`.
- The pending login row is consumed on success **and** on the 404/409 outcomes above, and on OpenCode Go's `502` for a sign-in with no workspace: the upstream code it carried has already been exchanged, so the user starts again either way.

`PUT /api/providers/:provider/accounts/order` rewrites the pool's order: body `{ids: string[]}` listing **every** row `GET …/accounts` returned for that provider — the caller's own and the ones teammates share with them ([teams.md](./teams.md)) — exactly once, first routed first. Anything else (a missing, duplicate, unknown or foreign id) is `400` and writes nothing. Priorities are renumbered `n..1`: own rows on `upstream_accounts.priority` in one transaction, then shared rows one by one through the pool extension's `set_shared_priority`, in the caller's pool only. `409 {"error":"the pool changed; reload and try again"}` when a share was withdrawn between the read and the write; the own rows already hold the order just sent, so reload and retry. This is the only route that orders a pool.

`PATCH /api/providers/:provider/accounts/:id` writes the operator's own settings on an account: body `{custom_label?: string | null, allow_credits?: boolean, strip_fast_mode?: boolean, strip_claude_code_line?: boolean, force_cache_ttl_1h?: boolean, request_body?: object | null}`, at least one present (`{}` is `400 nothing to update`; a body that is not a JSON object is `400 invalid body`). A field that is absent keeps its stored value, so sending only one never touches the others; whatever is sent is written in one statement.

- `custom_label` renames: trimmed, max 64 chars, `null`/`""` clears it and falls back to the upstream identity.
- `allow_credits` turns credit spillover on or off ([providers.md](./providers.md) § Codex "Credit spillover"). It must be a boolean, and the path's provider must support spillover (`codex` today); anything else is `400` before any row is looked up.
- `strip_fast_mode`: boolean, **Remove fast mode** for this account ([providers.md](./providers.md) § Request edits). `400 strip_fast_mode is not supported for this provider` on `grok` and `antigravity`, whatever the value, before any row is looked up.
- `strip_claude_code_line`: boolean, **Hide Claude Code identity** for this account, accepted for every provider.
- `force_cache_ttl_1h`: boolean, **Keep prompt cache for 1 hour** for this account. Accepted on `claude-code` and on the slug of the caller's own custom endpoint or CLI provider whose `format` is `anthropic`; `400 force_cache_ttl_1h is not supported for this provider` on every other builtin and on an OpenAI-format slug, whatever the value, before the row is written. A slug that is neither of the caller's goes on to the row lookup and its `404`.
- `request_body`: JSON object or `null`, **Custom request fields** for this account ([providers.md](./providers.md) § Request edits). Accepted on custom endpoints and CLI providers (`openai` and `anthropic` formats alike); `400 request_body is not supported for this provider` on every builtin provider, whatever the value, before any row is looked up. `{}` is normalized to `null` (cleared). Anything other than a JSON object or `null` is `400 invalid request_body`; serialized UTF-8 length over 16 KiB (16,384 bytes) is `400 request_body too large`. No key names are blocked.
- A value that is not a boolean on the four boolean fields is `400 invalid <field>`.

With `allow_credits`, a switch, or `request_body` in the body, the row must belong to the path's provider, else 404. For the switches and `request_body` the path's provider may also be the slug of the caller's own custom endpoint or CLI provider, whose one account row is the `account_id` the list routes return (below), so every per-account request edit is written by this one route.

It touches **only** those six columns — never tokens, priority, or the upstream-synced `label` (see [database.md](./database.md)) — and returns the stored values, `{ok: true, custom_label, allow_credits, strip_fast_mode, strip_claude_code_line, force_cache_ttl_1h, request_body}`. `GET …/accounts` returns the first five on every own row, plus `on_credits` (§ Routing module status surfaces in [providers.md](./providers.md)), `benched` (a bench is running on the row right now, whatever `status` reads) and `sign_in_expires_at` (an ISO time when the sign-in is known to be about to stop working — the provider's stated end once it is 7 days or less ahead, or the access token's expiry while the refresh token has been refused — else `null`; always `null` on a shared row — [providers.md](./providers.md) § Sign-in state). A shared row always reads `allow_credits: false`, `on_credits: false`; it reads the owner's `strip_fast_mode` / `strip_claude_code_line` / `force_cache_ttl_1h`, since those are the switches that apply to it, and the borrower cannot change them. 404 when the id is not the caller's — `403 {"error":"forbidden"}` instead when it is a row *shared with* the caller through the pool extension, a teammate's account ([extensions.md](./extensions.md) § Pool extension, [teams.md](./teams.md)), which also applies to unpause and delete. The order route (above) is the only write a borrower makes on a shared row, and it changes that row's place in the borrower's own pool only.

`POST /api/providers/:provider/accounts/:id/unpause` nulls the bench columns (`bench_until`, `bench_reason`, `bench_scopes_json`) for that account so it is eligible for acquire again ([providers.md](./providers.md) § Routing module "Manual unpause"). Session required. Returns `{ok: true}`. Idempotent when the account is not currently benched. 404 when the id is not the caller's **or** the row's `provider` does not match the path (403 for a shared row, as above). Does not rewrite usage snapshots, tokens, priority, labels, or the recorded sign-in state — a still-exhausted usage window keeps the account unusable for routing until `resets_at`, and a row whose sign-in expired keeps reading `reauth` until a request or a refresh succeeds. The next bench-status upstream response re-benches it.

`DELETE /api/providers/:provider/accounts/:id` removes the caller's own row of that builtin provider and returns `{ok: true}`. 404 when the id is not the caller's **or** the row's `provider` does not match the path (403 for a shared row, as above); a custom endpoint's or CLI provider's key row is removed only with its provider.

`PATCH /api/providers/:provider` sets the pool's routing strategy: body `{strategy}` — `ordered` is the only accepted value today, anything else is `400` ([providers.md](./providers.md) § Routing module). `:provider` is a builtin id; anything else is `400 invalid provider`. Upserts the `provider_settings` row ([database.md](./database.md)) and returns `{ok: true, strategy}`. The current value rides on `GET /api/providers/:provider/accounts` as a top-level `strategy` field (defaulting to `ordered` when no row exists) — no separate read route. The web app has no control for it while `ordered` is the only value ([admin-ui.md](./admin-ui.md) § Providers page). The request-edit switches are per account, on `PATCH …/accounts/:id` above.

## Custom endpoint keys

Custom providers (BYO OpenAI-/Anthropic-compatible endpoint — see [providers.md](./providers.md)) are managed through a separate route group, not `/api/providers/:provider/*` — `:provider` there is gated to the builtin union and always 400s on a custom slug. The one exception is the account write, `PATCH /api/providers/:provider/accounts/:id` above, which takes the caller's custom and CLI slugs for the request-edit switches.

### Management routes (session required)

| Method | Path | Notes |
|--------|------|-------|
| GET | `/api/custom-providers` | List the user's custom providers; masked key + computed status, never the raw key. With a pool extension, the response also carries `shared`: the endpoints other users share with the caller, each `{id, slug, name, format, status, account_id, share, usage, shadowed, strip_fast_mode, strip_claude_code_line, force_cache_ttl_1h, has_request_body}` and nothing that locates or unlocks the endpoint ([extensions.md](./extensions.md) § Pool extension; with the server binary these are teammates' endpoints, [teams.md](./teams.md); `has_request_body` is a boolean only, never the owner's JSON); without one it is an empty array. Each row also carries `account_id` — the id of the provider's single `upstream_accounts` row — so the Groups picker can pin a target to a custom endpoint's key like any other account ([admin-ui.md](./admin-ui.md) § Groups page); `null` if the account row is somehow missing. Each row (here and in the create/update/reorder responses) also carries the endpoint's `strip_fast_mode`, `strip_claude_code_line`, `force_cache_ttl_1h` and `request_body` (`object | null`), stored on that account row (`false` / `null` when it is missing), written through `PATCH /api/providers/:slug/accounts/:account_id` (above) |
| POST | `/api/custom-providers` | Create — body `{name, slug, format, base_url, api_key, count_tokens_mode?, count_tokens_url?, models_mode?, manual_models?}`; inserts the provider row plus one `upstream_accounts` row, in one transaction. `400` when the shared 20-provider budget is full, `409` when the slug is taken |
| PUT | `/api/custom-providers/:id` | Update — body `{name?, slug?, base_url?, api_key?, count_tokens_mode?, count_tokens_url?, models_mode?, manual_models?}`; `format` is immutable (`400` if a differing value is sent). A `slug` equal to the stored one is a no-op; a differing one **renames the model prefix**: trimmed and lowercased, validated like create (shape and reserved list → `400`; taken by another of the caller's custom or CLI providers → `409`), then the provider row, its `upstream_accounts` rows, its `provider_settings` row and every `<old>/<model>` group target are rewritten ([providers.md](./providers.md) § Custom endpoints) before the other fields apply. The whole edit, rename and key included, is one transaction: a failure leaves the endpoint as it was. Omitted or empty `api_key` keeps the stored key; a non-empty `api_key` re-encrypts and replaces it in place (same account row) |
| DELETE | `/api/custom-providers/:id` | Deletes the provider row, its `provider_settings` row and all its `upstream_accounts` rows (code-level cascade; the bench lives on those rows and goes with them) in one transaction, so a later endpoint under the same slug inherits nothing |
| POST | `/api/custom-providers/:id/unpause` | Nulls the bench columns on every `upstream_accounts` row of that endpoint (one key today). `{ok: true}`. Idempotent when none are benched. 404 if the id is not the caller's. Same contract as the builtin unpause: does not touch the stored key, and the next bench-status upstream response re-benches |
| PUT | `/api/custom-providers/order` | Reorder for display — body `{ids: string[]}` listing **every** one of the user's custom provider ids exactly once, in the desired order; renumbers `sort_order` densely in one transaction. `400` on a missing/extra/duplicate/foreign id (no partial write). Display only — routing is unaffected |
| POST | `/api/custom-providers/test` | Connectivity probe — body either `{format, base_url, api_key}` (pre-save) or `{id, base_url?}` (saved provider, uses its stored key); always `200` with `{ok, ...}` — see [providers.md](./providers.md) for the outcome mapping |

`count_tokens_mode` (`estimate` | `url` | `off`, default `estimate`) and `count_tokens_url` (contract: [providers.md](./providers.md) § Custom endpoints) apply **only when `format` is `openai`** — sending `count_tokens_mode` or a non-empty `count_tokens_url` on an anthropic-format provider is `400`, because that format already derives the endpoint from its base. On `openai`, `count_tokens_mode: "url"` requires a valid `count_tokens_url` (same URL guard as `base_url`), while `"estimate"` and `"off"` clear `count_tokens_url` to `null`. For backward compatibility with callers that send only `count_tokens_url` and omit `count_tokens_mode`: a non-empty `count_tokens_url` selects `"url"`, and clearing it with `""`/`null` falls back to `"estimate"`. The list/create/update responses all carry `count_tokens_mode` and `count_tokens_url` (`null` when unset).

The API key is **never** echoed back on any of these routes — `GET`/`POST`/`PUT` responses carry only `key_mask` (first 6 + `…` + last 4 of the plaintext key; a key shorter than 12 characters shows only its last 2, the rest as `*`). Same session-cookie auth as `/api/providers/*`; same origin-locked CORS (§ CORS).

## CLI devices and providers

The CLI-provider subsystem ([cli.md](./cli.md)) has two auth surfaces:

- **`/cli/v1/*`** — the CLI's own namespace: token-authenticated (device access tokens minted from rotating refresh tokens, HMAC-signed with `CLI_TOKEN_SECRET`), never session-authenticated. Besides login, tunnel providers and the WebSocket connect it carries the key and model-group routes `kano-proxy agent setup` and `agent launch` use — the session handlers behind a device authenticator, same validation and caps. Route table and token semantics: [cli.md](./cli.md) § Server routes / § Device auth.
- **`/api/cli/*`** — session-authenticated management for the web UI: devices on the Access page, providers on the Providers page, and the authorize view. Same origin-locked CORS as every `/api/*` route.

### Management routes (session required)

| Method | Path | Notes |
|--------|------|-------|
| GET | `/api/cli/devices` | The user's devices: `{id, name, last_seen_at, created_at, key_count}` — `key_count` is how many API keys the device minted and still exist, what the revoke confirmation names |
| PATCH | `/api/cli/devices/:id` | Rename the device (`{name}`, 1–64 chars); 404 when it is not the caller's |
| DELETE | `/api/cli/devices/:id` | Revoke: deletes the device row and, by cascade, the API keys it minted (idempotent — an absent or foreign id is still ok and deletes nothing). Next refresh fails; live sockets die at access-token expiry ([cli.md](./cli.md)) |
| GET | `/api/cli/providers` | The user's CLI providers + live connection state (read from the tunnel registry): `{id, slug, name, format, connected, account_id, models, models_updated_at, device_name, strip_fast_mode, strip_claude_code_line, force_cache_ttl_1h, request_body}` — `models` is the stored report with the expose filter applied, `device_name` is `null` once the registering device is gone, and `account_id` is the internal pool-state row the Groups picker pins to ([admin-ui.md](./admin-ui.md) § Groups page). `strip_fast_mode`, `strip_claude_code_line`, `force_cache_ttl_1h` and `request_body` (`object | null`) live on that account row (`false` / `null` when it is missing), written through `PATCH /api/providers/:slug/accounts/:account_id`. The body is `{providers, shared}`: `shared` is empty without a pool extension, and with the team pool extension lists the CLI providers teammates share with the caller as `{id, slug, name, format, connected, account_id, models, models_updated_at, share, usage, shadowed, strip_fast_mode, strip_claude_code_line, force_cache_ttl_1h, has_request_body}` — the owner's slug, name, format, live connection and exposed models; `share` and `usage` as on a shared endpoint; `shadowed` when the caller's own custom or CLI provider has that slug; the owner's switches read-only, and only a boolean for custom request fields. Never the device name ([extensions.md](./extensions.md) § Pool extension "Shared CLI providers") |
| PATCH | `/api/cli/providers/:id` | Rename display name — body `{name}` (1–64 chars). Slug/format immutable |
| DELETE | `/api/cli/providers/:id` | Delete the provider + its internal account row and its `provider_settings` row, force-close any live socket |
| GET | `/api/cli/login-requests/:id` | Pending login for the authorize view: `{device_name, approved}`. 404 when unknown/expired |
| POST | `/api/cli/login-requests/:id/approve` | Binds the request to the session user, generates the one-time code, returns `{ok: true, code}` — plaintext exactly once; only the hash is stored. 404 when unknown/expired, 400 `already approved` when it was approved or used |
| POST | `/api/cli/login-requests/:id/deny` | Deletes the pending request |

The login-request read/approve/deny routes are the one place a session route touches `cli_login_requests`; the request row is unauthenticated until approve stamps the session's `user_id` onto it, which is what scopes the resulting device.

## Model groups

Virtual endpoints — a slug under `/g/`, plus per-group models each mapping a name to ordered `provider/model` targets (contract: [providers.md](./providers.md) § Model groups; UI: [admin-ui.md](./admin-ui.md) § Groups page). Same session-cookie auth and origin-locked CORS as every `/api/*` route.

### Management routes (session required)

| Method | Path | Notes |
|--------|------|-------|
| GET | `/api/model-groups` | List the user's groups, `{groups: [{id, name, slug, strategy, mcp_account_id, mcp_account_label, launch, models, updated_at}]}`. `launch` is `{chrome, remote_control, separate_model}`, three booleans: what `kano-proxy agent launch claude-code` does without flags ([cli.md](./cli.md) § Command surface, `agent config`). Every group carries them; only the `claude-code` group's are read. `mcp_account_id` is the group's MCP account ([mcp-connectors.md](./mcp-connectors.md)) or `null`; `mcp_account_label` its read-time display label (`custom_label` \|\| `label`). `models` is the group's model list; each model is `{name, targets, routing}` where `targets` is the priority-ordered array of `{model, account_id, account_label}` — `account_id` `null` for an unpinned (whole-pool) target; `account_label` is resolved at read time for display (`custom_label` \|\| upstream `label`, `null` when unpinned or the pin no longer resolves: the account was removed or is no longer shared with the caller) and is **never** stored. `routing` is that model's current-route indicator ([providers.md](./providers.md) § Routing module): `{current_target_index, targets: [{usable, reason, unusable_until}]}`, aligned by index with its `targets`. Computed at read time from **stored state only** (bench columns + usage snapshots — the same facts dispatch uses; no upstream calls). `current_target_index` is the target the ordered walk would dispatch right now (`null` when none is usable); per-target `reason` is `null` when usable, else `"benched"` \| `"limit"` (bench wins when both apply and expires later) \| `"unresolved"` (prefix no longer resolves) \| `"no_account"` (the pin no longer resolves, or the unpinned pool is empty); `unusable_until` is an ISO timestamp or `null` when unknown. Unpinned targets are usable when the provider pool has ≥1 usable account |
| POST | `/api/model-groups` | Create — body `{name, slug, models, strategy?, mcp_account_id?, launch?}`; `launch` is an object with any of its three booleans, an omitted one taking the default (`chrome` and `remote_control` `true`, `separate_model` `false`), an unknown or non-boolean one a `400`; `mcp_account_id`, when a string, must be a `claude-code` row the caller owns (shared rows are refused), `null`/absent for none (`strategy` defaults to `ordered`; only `ordered` accepted today — [providers.md](./providers.md) § Routing module). `models` is an array of `{name, targets}`; each target is `{model, account_id?}` or a bare `"provider/model"` string (shorthand for `{model}`). Validation: `name` trimmed, 1–64 chars, free text, unique per user; `slug` matches the custom-provider slug shape (`^[a-z0-9](?:[a-z0-9-]{0,30}[a-z0-9])?$`), unique across the caller's groups; `models` 1–20 entries, each `name` trimmed, 1–128 chars, no whitespace (`/` allowed), no duplicate names in the payload (group-scoped uniqueness — other groups may reuse a name); per model `targets` 1–20 entries, each `model` parses as `provider/model` with a prefix that is a builtin, one of the caller's custom or CLI slugs, or the slug of a custom endpoint or CLI provider the pool extension shares with the caller (a teammate's, [teams.md](./teams.md)); `account_id`, when present, must be an `upstream_accounts` row whose `provider` matches the target's prefix and that is owned by the caller or is a builtin row the pool extension currently shares with the caller ([providers.md](./providers.md) § Model groups "Account pinning"; an extension error answers `500`, never a misleading `400`); no duplicate `model`+`account_id` pairs within one model's list; max 50 groups per user. `400` with a field-level message on any violation |
| PUT | `/api/model-groups/:id` | Update — body `{name?, slug?, models?, strategy?, mcp_account_id?, launch?}` (`null` clears the MCP account; `launch` changes only the booleans it names); `models`, when present, replaces the whole set (no per-entry patching — order is the semantics for targets, and the model set is saved as one unit). Changing `slug` moves the endpoint URL immediately. Same validation as create, except that a target matching one of the group's stored targets (same `model` and `account_id`) keeps its pin even when the account no longer resolves ([providers.md](./providers.md) § Model groups "Account pinning"). 404 when the id is not the caller's |
| DELETE | `/api/model-groups/:id` | Delete (model rows cascade). Requests already in flight finish; the next request to `/g/<slug>/…` is a 404 |

## Encryption

- `TOKEN_ENCRYPTION_KEY`: 32-byte key (base64) for AES-256-GCM of the stored credential (tokens and provider fields, `upstream_accounts.encrypted_payload`) at rest. Layout: `base64(iv12 ‖ ciphertext ‖ tag)` of the JSON plaintext. Key derivation: base64-decode the value (`atob` rules: standard alphabet, padding optional, whitespace ignored); a value that does not decode is SHA-256'd as a string, and decoded bytes of any length other than 32 are SHA-256'd. Both are fixed by `crypto/token_crypto.rs`; rows already stored depend on them, and a changed key makes every stored credential unreadable.
- Never return raw upstream tokens to the browser.
