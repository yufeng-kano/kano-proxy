# claude.ai connectors through a model group

A Claude Code session pointed at the proxy authenticates with a project API key, and Claude Code then loads **no claude.ai connectors** (Gmail, Drive, the connectors a user adds on claude.ai): it fetches them only with the claude.ai sign-in of the machine it runs on, and an API-key-style credential takes precedence over that sign-in. Anthropic's Remote Control is refused the same way whenever `ANTHROPIC_BASE_URL` is not `api.anthropic.com`; nothing on the proxy side changes that, and this document does not try to. The CLI's own `--remote-control` relay is separate ([remote-control.md](./remote-control.md)).

The proxy closes the connector gap on the server instead: a model group names one of its owner's **Claude Code accounts** as its **MCP account**, the proxy lists that account's claude.ai connectors and relays the MCP traffic to them with the account's own OAuth token, and `agent launch` hands the connectors to Claude Code as ordinary HTTP MCP servers. The token never leaves the server, the client keeps its API-key setup, and no claude.ai sign-in is needed on the client machine (operator decision 2026-12-05, chosen over passing the client's own claude.ai token through the proxy).

## What the account is

- `model_groups.mcp_account_id` ([database.md](./database.md)): nullable, `→ upstream_accounts.id ON DELETE SET NULL`. Removing the account turns the group's connectors off; nothing else references it.
- It must be a `claude-code` row **owned by the group's owner**. A row a teammate shares ([teams.md](./teams.md)) is refused at write time and never resolved at read time: the connectors are the account holder's own mail and files, and a share is for model requests only. Resolution is a point lookup with `user_id = group.user_id`, never the pool extension.
- One account per group. The connectors are exactly what that claude.ai account has connected on claude.ai; the proxy adds or removes none.
- The OAuth scope. Claude sign-ins request `user:mcp_servers` in addition to the model scopes (`ClaudeOAuth::SCOPE`, [auth.md](./auth.md) § Upstream OAuth); it is in the scope list Claude Code requests for the same public client. An account bound before the scope was added lacks it: Anthropic refuses the connector list, the proxy answers `mcp_reauth_required`, and **Sign in again** on the account's Providers row (the reconnect flow: it replaces the credential of the same row, so the group keeps pointing at it) fixes it.

## Routes

Mounted with the group endpoints ([api.md](./api.md) § Group endpoints), behind the same API-key middleware. The slug resolves scoped to the key's owner; an unknown slug is `404`.

| Route | Answer |
|-------|--------|
| `GET /g/<slug>/mcp` | `{"account": {"id", "label"} \| null, "servers": [{"id", "name"}]}`. `account` `null` = the group has no MCP account (or it no longer resolves): `servers` is `[]`, not an error. Otherwise the connectors of the account, from Anthropic's `GET /v1/mcp_servers` (all pages), `name` = its `display_name` |
| `POST /g/<slug>/mcp/<server_id>` | relayed to `https://mcp-proxy.anthropic.com/v1/mcp/<server_id>` (MCP Streamable HTTP) |
| `DELETE /g/<slug>/mcp/<server_id>` | relayed the same way (session end) |
| `GET /g/<slug>/mcp/<server_id>` | `405`, `Allow: POST, DELETE`. The standalone notification stream is not offered — Claude Code itself turns it off for claude.ai connectors, and the spec lets a server answer `405` |

- **Keys.** Only a **launch key** may use these routes: a key a CLI device minted for one `agent launch` session (`api_keys.launch` = 1, set by `POST /cli/v1/keys` with `"launch": true`, [cli.md](./cli.md) § Keys and groups). Any other key — one created on the Access page, an `agent setup` key that lives on in the agent's config file — gets `403` code `mcp_launch_key_required` (operator decision 2026-12-05, narrowed from every device key). A key pasted into a third-party tool, or left behind in a settings file, must not become a way into its owner's mail. Keys minted by CLI 2.7 launches are marked by migration `0014` from their name (`<agent>-launch@<device>`); CLI 2.8 sends the flag.
- **`server_id`** must match `^[A-Za-z0-9_-]{1,128}$` (`404` otherwise). Whether it is one of the account's connectors is Anthropic's check, against the account's own token.
- **Request.** Body capped at 4 MiB (`413`). Forwarded headers: `content-type`, `accept`, `mcp-session-id`, `mcp-protocol-version`, `mcp-method`, `last-event-id`, `x-mcp-client-session-id`; `user-agent` is the client's when it sends one, else the Claude Code fingerprint. Anthropic's MCP proxy refuses a request without `x-mcp-client-session-id` (`400`, "Field required"; Claude Code sends it only to its own claude.ai transport, not to an HTTP server from `--mcp-config`), so when the client sends none the proxy fills one in: a UUID-shaped SHA-256 digest of the API key id, the same for every call one launch makes and never the key id itself. The client's `authorization` / `x-api-key` never travel: the upstream gets `Authorization: Bearer <account access token>`, refreshed through the account's normal single-flight refresh first. Response headers wait at most 10 minutes (a tool call can be slow); an ingress in front of the server may cut a silent response sooner (cloudflared's idle timeout is about 100 s).
- **Response.** Status and body pass through, the body **streamed** (an SSE answer is relayed chunk by chunk, never buffered; a client that goes away drops the upstream request). Kept headers: `content-type`, `mcp-session-id`, `cache-control`. An upstream `404` stays `404` — it is how an expired MCP session tells the client to initialize again.
- **Upstream `401`/`403` is never relayed as such**: an HTTP MCP client reads `401` as "start OAuth against this URL" and would try to sign in to the proxy. Both become `502` with code `mcp_reauth_required` ("sign in to this Claude account again on the Providers page to grant connector access"). A transport failure is `502` `mcp_upstream_unavailable`; a timeout `504`.
- **Errors** use the OpenAI envelope (`{"error": {"message", "type", "code"}}`), like every non-Anthropic surface.

## What the key gate does not cover

Stated plainly, so nobody reads more into it:

- **A signed-in device can always start a launch.** Whoever can run `kano-proxy` on a machine whose CLI is signed in (a shell on that machine, the user's own account there) can mint a launch key and reach the connectors. The gate removes long-lived keys from the picture; it does not decide which devices may use connectors. Signing a device out (`kano-proxy logout`) or revoking it on the Access page does.
- **"One session" is the CLI's promise, not the server's.** Keys do not expire: a launch key lives until the launch revokes it, and a launch that dies leaves it to the next launch's sweep ([cli.md](./cli.md) § `agent launch`). The Connectors tab (§ What is recorded) shows such a key still in use.
- The account token stays on the server either way, and the relay passes no content anywhere else.

## What is recorded

`mcp_connector_use` ([database.md](./database.md)): **one row per key and connector** — the key's id, and its name and device name as they were at first use, the MCP account's id and label, the connector's id and display name, how many calls were relayed and how many came back non-2xx, the first and the last call. Each relayed `POST` adds one call (an `initialize`, a `tools/list`, a tool call alike; a `DELETE` adds nothing). The ids are plain text, not foreign keys: a launch key is deleted when its session ends and revoking a device deletes its keys, so a foreign key would erase the record exactly when it is wanted. The row goes with the user (`ON DELETE CASCADE`) and after 90 days without a call (the daily retention sweep, [logging.md](./logging.md)). The display name is the one the list route returned for that connector id since the server started; a connector called before any list since a restart is recorded by id alone. The write is best-effort: it never delays or fails the relayed call. The Access page shows these rows on its **Connectors** tab ([admin-ui.md](./admin-ui.md) § Access page).

Nothing else per call: no `request_logs` row (a connector call is not a model request and has no tokens), no JSON-RPC method or tool name, and no prompt or result content anywhere. A key's spend limit gates these `POST`s like any other (a launch key has none unless one is set on the Access page), but they add no spend. A failed relay logs one `tracing` line with the status, the group id and the server id ([logging.md](./logging.md)). A `RequestPolicy` a composing binary installs would see these routes like any other `POST` ([extensions.md](./extensions.md)); the server binary installs none. What a connector returns becomes part of the conversation, so it is counted later as ordinary input tokens of the model request that carries it — like any text the user pastes.

## `agent launch`

After minting its key, a Claude Code launch reads `GET <base>/g/claude-code/mcp` with that key ([cli.md](./cli.md) § Command surface):

- Servers listed → it writes `<launch-id>.mcp.json` (private, beside the settings file, removed with it) and passes `--mcp-config <file>`. One entry per connector: `{"type": "http", "url": "<base>/g/claude-code/mcp/<id>", "headers": {"Authorization": "Bearer <key>"}}`, named `claude_ai_<display name>` (every character outside `[A-Za-z0-9_-]` → `_`, a repeat gets `_2`, `_3`…). That is the name Claude Code's own `claude.ai <display name>` normalizes to, so tool names — and permission rules written for them — stay `mcp__claude_ai_Gmail__…`. It prints `✓ N claude.ai connectors from <account label>`.
- `account: null`, or a server without the route (`404`) → nothing is written and nothing is printed.
- Any other failure (`mcp_reauth_required`, the network) → one dim line naming it, and the session starts without connectors. Connectors never block a launch.
- `--mcp-config` may be passed again by the user; Claude Code merges every file given. `--strict-mcp-config` still loads these, since they come in through `--mcp-config`.
- `agent launch claude-code --chrome` puts its `kano-chrome` server in the same file, which is then written with or without connectors ([cli.md](./cli.md) § Command surface). The entry sets `CLAUDE_CHROME_PERMISSION_MODE=skip_all_permission_checks` so the extension skips its per-site confirmation once Claude Code has approved the call. The standalone server sends no session scope, so the extension uses its shared `Claude (MCP)` tab group and opens a new focused Chrome window when none exists ([cli.md](./cli.md) § Command surface). It is a local process and has nothing to do with the proxy's connector routes.
- `agent setup` does not write connectors: its configuration is persistent and the list changes on claude.ai; that is a later step if wanted.

## Web UI

The Groups page's create/edit dialog column ① gets an **MCP account** select under the slug: **None** plus the viewer's own Claude Code accounts (shared rows are not offered). It carries no hint (operator decision 2026-12-07, [admin-ui.md](./admin-ui.md) § Design restraint): the group's Claude Code launches get that account's claude.ai connectors, and an account signed in before this feature needs **Sign in again** first, which the docs site says. The detail head shows "MCP: {account label}" when one is set ([admin-ui.md](./admin-ui.md) § Groups page).
