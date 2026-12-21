# App connect

Lets a first-party app (here "Example App", id `example-app`) obtain a Kano Proxy API key for the signed-in user with one click, instead of the user copying a key and a base URL by hand. It is for first-party apps only: there is no third-party registration and there are no OAuth access or refresh tokens. The wire shape is the OAuth 2.0 authorization code grant with PKCE, so it can later move to a central account service or open to third parties without changing the apps, but the token it returns is an ordinary project API key.

The server code is `apps/api/crates/kano-proxy-api/src/connect/` (`routes.rs`, `store.rs`); the web side is `apps/web/src/pages/ConnectAuthorizePage.vue` and `apps/web/src/connect/client.ts`. The feature is on only when `CONNECT_APPS_JSON` lists an app.

## Why a key and not tokens

The apps call the proxy from background workers, long after the user left. A short-lived access token would force every app to run refresh logic for queued work, and a refresh token is as long-lived as a key without being easier to revoke. A key already has revocation and spend limits ([auth.md](./auth.md) § Client API keys), so the token response carries one.

## Registered apps

Apps are configured, not registered through a UI. `CONNECT_APPS_JSON` in the root `.env` is a JSON array, read by the server binary at start (`ServerConfig`, `apps/api/crates/kano-proxy-api/src/config.rs`). Empty or unset disables the feature: the authorize page shows "unavailable", and the token route answers `invalid_client`. A malformed value stops the API at start, with an error that names the entry and field (for JSON that does not have this shape, the line and column) but never the value: not a JSON array of these objects (unknown fields included), an empty `id` or `name`, a duplicate `id`, a `redirect_uri` that is not an absolute http(s) URL without a fragment, or a `secret_sha256` that is not 64 hex characters.

```json
[{"id": "example-app", "name": "Example App", "redirect_uri": "https://<app-domain>/api/kano/callback", "secret_sha256": "<hex sha256 of the client secret>"}]
```

- `redirect_uri` is compared byte for byte. There is no prefix or wildcard matching.
- Only the secret's SHA-256 is held here; the plaintext lives in the app's own secret store. The comparison is constant-time.
- The real values live in the server's `.env`; tracked files use placeholders. The API reads `.env` when its container is created, so a change takes effect once the `api` container is recreated.

## Flow

1. The app sends the browser to `GET /connect/authorize?response_type=code&client_id=<id>&redirect_uri=<exact>&state=<opaque>&code_challenge=<b64url sha256(verifier)>&code_challenge_method=S256`. This is a web route that the web app's `main.ts` always registers, session-gated like every route that is not public: a signed-out user goes through Google sign-in and comes back to the same URL. The route is `bare` and `restorable: false` ([extensions.md](./extensions.md) § Web shell).
2. The page checks `response_type`, `state`, the challenge method and the challenge's shape itself (a repeated parameter reads as missing), then asks `GET /api/connect/clients/:id?redirect_uri=…` for the app's display name. That route answers `{id, name}`, `404` for an unknown app or a mismatched redirect URI alike, and `503` while no app is configured. Unknown app, mismatched redirect URI, `response_type` other than `code`, a missing `state`, a method other than `S256` or a challenge that is not 43 base64url characters → the page shows an error and **never redirects**, so the page cannot be used as an open redirect. Any other failure of the check (network, session, server error) shows a generic failure, also without redirecting.
3. The page shows the app name and the signed-in account, with Approve and Cancel. Cancel redirects to `redirect_uri?error=access_denied&state=…`, only for a request step 2 confirmed.
4. Approve → `POST /api/connect/approve` (session, usage-notice and Origin gate, `apps/api/crates/kano-proxy-api/src/http/guard.rs`) with `{client_id, redirect_uri, state, code_challenge, code_challenge_method}`. The server re-validates (registered app and exact redirect URI, a non-empty `state`, `S256` and a 43-character base64url challenge; `400` otherwise, `503` while no app is configured), stores a code and answers `{redirect_to}` = `redirect_uri?code=…&state=…`; the page navigates there. A failure to store the code is a `503` and the page shows an inline error, staying where it is. **No key is created at approval**: an abandoned callback must neither leave an unclaimed key nor revoke the working one.
5. The app's backend calls `POST /api/connect/token` with `application/x-www-form-urlencoded` `grant_type=authorization_code&code&redirect_uri&client_id&client_secret&code_verifier`. It is not session-authenticated and not behind the guard; it is a server-to-server call.
   - 200 `{"access_token": "sk-kano-proxy-…", "token_type": "bearer"}`. No `expires_in`, no `refresh_token`.
   - 400 `{"error": "invalid_request" | "invalid_grant" | "unsupported_grant_type"}` (`invalid_request` for another content type, a parameter sent twice, or a missing or empty `grant_type`, `code`, `redirect_uri` or `code_verifier`); 401 `{"error": "invalid_client"}`, also for a missing `client_id` or `client_secret`. A storage failure is 500 `{"error": "server_error"}`, which changes nothing.

Every `/api/connect/*` response is `no-store`. The two session routes answer errors as `{"error": "<message>"}` like the other session APIs: `401` without a session, `403 notice_required` before the usage notice is accepted, `403` for a mutation from another origin.

## Codes

- 32 random bytes, base64url; stored as SHA-256 only. Lifetime 60 seconds, single use.
- Bound to user, app, redirect URI and the PKCE challenge. The exchange checks the app, the redirect URI and the verifier; any mismatch, reuse or expiry is `invalid_grant`, and the key goes to the user the code was issued to. A code presented with the wrong app, redirect URI or verifier is burned, since whoever holds it is not the app it was issued to. Client authentication is checked first: a failed one (`invalid_client`) leaves the code untouched.
- Consumption is a conditional update (`used_at IS NULL AND expires_at > now`), so two concurrent exchanges cannot both succeed.
- Expired codes, used or not, are deleted by the daily retention sweep (`apps/api/crates/kano-proxy-api/src/maintenance/retention.rs`, [teams.md](./teams.md) § Data).

## One key per user and app

The exchange runs in one transaction: consume the code, take a transaction-scoped advisory lock on the `(user, app)` pair (a row lock cannot cover the first connect, when no row exists yet), create the new key through the core's executor-generic `db::keys::create_key`, point the mapping row at it, and delete the previous key through `db::keys::delete_key` ([auth.md](./auth.md) § Client API keys). Either all of it lands or none of it does. Re-connecting therefore replaces the key; an app user who connects a second app account to the same Kano Proxy user disconnects the first.

The key is named after the app (`Example App`), carries no spend limit and the core default `spend_limit_include_oauth = 1`, so a limit the user sets later also covers subscription traffic. It appears on the Access page like any key; deleting it there cascades the mapping row away. Its requests are routed like any other key's: the user's own pool, anything their team shares with them under the team's limits ([teams.md](./teams.md)), and the key's spend limit once one is set.

## Storage

`cloud_0004_connect.sql` in the second migration history (`apps/api/crates/kano-proxy-api/migrations/`, [database.md](./database.md) § Migrations; the `cloud_` prefix is historical):

```text
cloud_connect_codes  code_hash TEXT PK, user_id → users(id) ON DELETE CASCADE, client_id,
                     redirect_uri, code_challenge, created_at BIGINT, expires_at BIGINT,
                     used_at BIGINT NULL
                     indexes on expires_at and user_id
cloud_connect_keys   user_id → users(id) ON DELETE CASCADE, client_id,
                     api_key_id → api_keys(id) ON DELETE CASCADE UNIQUE, created_at BIGINT,
                     PRIMARY KEY (user_id, client_id)
```

## Safety

- Never log codes, verifiers, client secrets or keys; log app id, user id and outcome.
- Caddy sends `Content-Security-Policy` with `frame-ancestors 'none'` and `X-Frame-Options: DENY` on every response (no page of the app is meant to be framed, [deployment.md](./deployment.md) § Security headers), so Approve cannot be clickjacked.
- Approve requires the session cookie and the app origin, so another site cannot submit it.
