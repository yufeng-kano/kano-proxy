# Product

## Goals

1. **OpenAI-compatible surface** (`/openai/v1`) for coding agents (CC Switch, OpenAI SDKs) — Chat Completions plus the **Responses API** (`/responses`), which is what the Codex CLI speaks, so Codex can drive any bound provider through the proxy.
2. **Anthropic Messages surface** (`/anthropic`) for Claude Code and Anthropic-shaped clients.
3. **Every bound subscription provider** (`claude-code`, `codex`, `grok`, `antigravity`, `opencode-go`) is available on **both** surfaces via format adapters — not “one API format per provider.”
4. **Per-user subscription account pools** (not shared Platform API keys as the product).
5. **User-defined custom upstream providers:** bring your own OpenAI- or Anthropic-compatible endpoint (base URL + API key) and it behaves like a built-in provider — a slug, model ids `slug/upstream`, both surfaces, pool/bench inherited (see [providers.md](./providers.md)).
6. **Model groups:** per-user virtual endpoints (`/g/<slug>/openai/v1`, `/g/<slug>/anthropic`) whose configured model names each expand to an ordered list of `provider/model` targets — one mechanism for both per-client model mapping (a client's hard-coded names get their own endpoint) and joining the same model across different accounts/prefixes, with cross-provider failover by target order (see [providers.md](./providers.md)).
7. **Admin web UI:** bind accounts, see 5h/Week (or weekly) usage %, manage API keys, manage custom endpoints and model groups.
8. **Multi-tenant isolation:** User A’s pool never serves User B, unless A shares an account with a team B belongs to (goal 9).
9. **Teams:** a user creates at most one team and belongs to at most one. Every member may share their own upstream accounts, custom endpoints and CLI providers with the team; the sharer sets per-member limits and per-share caps, and members reach shared accounts with their own API keys, inside their own pools ([teams.md](./teams.md)).
10. **App connect:** a first-party app listed in `CONNECT_APPS_JSON` obtains an ordinary project API key for the signed-in user through `/connect/authorize` (authorization code with PKCE), instead of the user copying a key and a base URL by hand ([app-connect.md](./app-connect.md)). Off while no app is listed.
11. **Opt-in public site:** with `PUBLIC_SITE=true`, an instance adds a home page, Terms of Service and Privacy Notice for signed-out visitors ([public-pages.md](./public-pages.md)). Off by default.

## Non-goals (now)

- Official Platform API-key aggregation as primary product
- Usage-balanced / weighted routing across model-group targets (groups ship ordered-priority only; balancing needs stickiness first — see [providers.md](./providers.md))
- Embeddings / image generation / audio **output** (audio **input** via `/openai/v1/chat/completions` and speech-to-text **audio transcriptions** via `/openai/v1/audio/transcriptions` on custom OpenAI providers are supported — see [api.md](./api.md))
- Staging environment
- Content logging or prompt audit storage
- Inventing Grok sticky headers (`x-grok-conv-id` etc.)
- Stateful Responses API features: `previous_response_id`, `conversation`, `background`, `GET /responses/{id}`, and hosted tools executed by the proxy (web search, code interpreter, …). The proxy keeps no upstream state (`store: false` everywhere); hosted tools pass through to codex only (see [api.md](./api.md) § `POST /openai/v1/responses`)

## Tenants

- Anyone can sign in with **Google OIDC**.
- Each user:
  - Binds zero or more upstream accounts per provider
  - Issues **multiple** client API keys (no expiry; revoke by delete)
  - Sees only their accounts, keys, and usage, plus the accounts teammates share with them

## Usage notice

Every user accepts a short usage notice before the web app does anything else, and again when it changes (operator decision 2026-11-02). It says that Kano Proxy is unofficial, that it signs in to subscription accounts the way each provider's own CLI does and this may break the provider's terms, that providers have restricted accounts used this way, that users connect only accounts they hold, that upstream endpoints are undocumented, and that the software comes without warranty. On an instance with the public site on, the same checkbox also agrees to the operator's Terms of Service and Privacy Notice ([public-pages.md](./public-pages.md) § Usage notice). The notice gates nothing else: once it is accepted, every provider, pool and route works the same.

- The gate and its versioning: [auth.md](./auth.md) § Usage notice
- The page: [admin-ui.md](./admin-ui.md) § Usage notice page
- The longer public explanation: the docs site's **Risks and terms** page ([docs-site.md](./docs-site.md) § Content)

## Providers (MVP = all)

| Provider id | Upstream | Login | Pool |
|-------------|----------|-------|------|
| `claude-code` | Anthropic Messages via Claude Code OAuth | Browser OAuth + paste `code#state` | Multi-account |
| `codex` | ChatGPT Codex backend | Browser OAuth (public redirect or paste) | Multi-account |
| `grok` | xAI Chat Completions via SuperGrok OAuth | Device code (and future ingest methods) | Multi-account |
| `antigravity` | Gemini via the Google Antigravity CloudCode API (Google AI Pro / Ultra) | Browser OAuth + paste the localhost callback | Multi-account |
| `opencode-go` | Coding models from many vendors via the OpenCode Go subscription | Device code, or a pasted workspace API key | Multi-account |

Token **acquisition methods may differ**; once stored, pool semantics are the same: priority, acquire, bench on 401/402/403/429, reorder, remove.

### Custom endpoints (user-defined)

Any user can also add their own OpenAI- or Anthropic-compatible endpoint (a self-hosted gateway, another provider's API, a proxy they run) by giving it a **slug**, a **base URL**, an **API key**, and a **format** (`openai` | `anthropic`). Once added it is a first-class provider on both surfaces with model ids `slug/upstream` and the same account-pool / bench / failover semantics as built-ins — see [providers.md](./providers.md) for the full contract, [database.md](./database.md) for the `custom_providers` table, and [auth.md](./auth.md) for the admin REST routes. Custom providers deliberately diverge from built-ins in two ways: an **openai**-format endpoint forwards the client's body near-verbatim (including `temperature` and `reasoning_effort`, with no ceiling clamp and no default — built-ins forward `temperature`/`top_p` too, but `grok` and `claude-code` clamp/default it and `codex` ignores it entirely; custom-openai may rewrite only `reasoning_effort` on a same-account retry after a recognized unsupported-effort 400, see [api.md](./api.md)), and neither format has a usage/billing surface to poll.

## Model naming

Same id on **both** surfaces (OpenAI and Anthropic):

```text
{provider}/{upstream_model_id}
```

Examples:

- `claude-code/claude-opus-5`
- `codex/gpt-5.6-sol`
- `grok/grok-4.5`
- `antigravity/gemini-3-flash`
- `opencode-go/kimi-k3`
- `<your-slug>/<upstream_model_id>` — a user-defined custom endpoint. Only the *first* `/` splits the id, so an upstream id that itself contains `/` (e.g. an OpenRouter-style `org/model`) still routes: `openrouter/anthropic/claude-3.7-sonnet` is slug `openrouter`, upstream id `anthropic/claude-3.7-sonnet`.

On the shared bases every id must carry a prefix — bare ids are rejected. **Model groups** are called through their own endpoints instead: on `/g/<slug>/…` only that group's configured model names resolve, each expanding to its first usable `provider/model` target before dispatch ([providers.md](./providers.md) § Model groups). The path prefix is what keeps the two namespaces from ever colliding.

`GET /openai/v1/models` and `GET /anthropic/v1/models` list the same live catalog for the **authenticated user’s currently usable accounts** (ids always `provider/upstream`); each group endpoint's own `/models` lists that group's model names.

## Client capabilities (required)

Must work for coding agents:

- Streaming SSE (no full-stream buffer)
- `messages` multi-turn including tool rounds
- `tools` / `tool_choice`
- Vision (`image_url` / Anthropic image blocks)
- `response_format` / JSON schema where upstream allows
- `max_tokens` / Anthropic `max_tokens`
- `reasoning_effort` (see [api.md](./api.md))
- `stop` / Anthropic `stop_sequences`
- `temperature` / `top_p`: forwarded to `grok` and `claude-code` (temperature clamped/defaulted per provider), **ignored** for `codex`; `opencode-go` and a **custom openai-format** provider forward both verbatim (see [api.md](./api.md))

## Usage UI

| Provider | Windows |
|----------|---------|
| Claude | 5h % (none on a verified Ultra account), Week %, optional scoped weekly rows |
| Codex | Dynamic windows from upstream (5h and/or Week; omit missing) |
| Grok | Weekly % from subscription billing surface (unofficial; stale on failure) |
| Antigravity | Per-group quota windows from `retrieveUserQuotaSummary` |
| OpenCode Go | 5h %, Week %, Month % (the billing cycle) |
| Custom endpoints | None — static API keys have no usage/billing surface to poll; the admin UI shows only a status dot (active/benched) |

## Success criteria

- Coding agent can set OpenAI base + key + `provider/model` and complete a multi-tool turn for any bound provider.
- Anthropic client can set Anthropic base + key + the **same** `provider/model` and complete Messages (Claude: tools + `cache_control` passthrough; Grok/Codex: converted).
- Admin can add multiple accounts, see usage bars, reorder/remove, mint/revoke keys.
- Admin can add a custom OpenAI- or Anthropic-compatible endpoint (slug + base URL + API key) and immediately call it as `slug/model` on both surfaces, same as a built-in provider.
