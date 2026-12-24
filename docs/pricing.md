# Pricing & spend

Estimated USD cost per request, computed from logged token counts and a public per-model price table. Powers the Overview spend cards, per-API-key spend limits ([admin-ui.md](./admin-ui.md), [auth.md](./auth.md)) and the OpenRouter-compatible `usage.cost` on Chat Completions responses (§ Cost in the response).

**Estimates, not invoices.** Costs are derived from `request_logs` token fields and list prices; they exist so an operator can bound and compare usage, not to reconcile a bill. Subscription (OAuth) traffic through `claude-code` / `codex` / `grok` / `antigravity` / `opencode-go` is priced at the same list rates — that is the "what would this have cost via API" number, which is also what makes the per-key include-OAuth toggle meaningful.

## Price table

- **Primary source:** LiteLLM's community-maintained table — `https://raw.githubusercontent.com/BerriAI/litellm/main/model_prices_and_context_window.json`.
- **OpenRouter source:** for rows whose provider prefix is exactly `openrouter`, the public OpenRouter catalog — `https://openrouter.ai/api/v1/models` — is authoritative. It supplies provider-specific prices that LiteLLM may not list. Its default `pricing.prompt`, `pricing.completion`, `pricing.input_cache_read`, and `pricing.input_cache_write` rates map to this proxy's input, output, cache-read, and cache-creation rates. A catalog record must supply both prompt and completion rates to be usable; partial records are unpriced, never completed with a zero rate. Models with catalog `pricing.overrides` are also left unpriced: this proxy records aggregate token counts, not the threshold/timestamp inputs needed to apply conditional rates safely. Fixed request, image, web-search, and other non-token catalog charges are likewise outside the stored token-cost formula.
- Both sources are fetched server-side, trimmed to the four per-token rates this proxy uses, kept apart per source, and merged into one table held in the in-process cache (`pricing:litellm:v1`): fresh for **24h**, stale-served for up to 7 days. A per-process memo in front of it rechecks the cache at most every 5 minutes, so steady-state request handling costs no cache read. A restart starts with no table until the next refresh. Only an entry from the OpenRouter catalog (tagged with its source) can price an OpenRouter row; a LiteLLM `openrouter/<id>` entry never can, and an OpenRouter catalog entry never prices any other provider's row.
- A failed source fetch (an error, or a response that trims to nothing) keeps that source's last copy regardless of age, so one source's outage never discards the other's prices. A failed OpenRouter catalog fetch still refreshes LiteLLM prices, but leaves OpenRouter rows unpriced when no prior catalog copy exists; with no applicable copy or source entry, costs are `NULL` (unknown), never guessed. Pricing must never fail or delay a proxied request — proxy request logging never fetches; refreshes run off the critical path, from the daily maintenance task (03:17 UTC, when the table is missing or older than 24h — [logging.md](./logging.md) § Retention sweep) or from an admin read that re-prices rows (`GET /api/usage/summary`, `GET /api/logs`, `/api/logs/facets`, `/api/logs/export`) when no table is loaded.

## Model matching

`request_logs.model` is `provider/upstream…`; the LiteLLM table keys are bare model ids, sometimes vendor-prefixed. Matching is normalization + a fallback chain, first hit wins:

1. Normalize: lowercase, strip a trailing bracket variant (`claude-opus-5[1m]` → `claude-opus-5`).
2. For an `openrouter/...` row, exact match only on a source-tagged OpenRouter catalog entry for `openrouter/<full upstream id>`. This preserves the OpenRouter provider-specific rate and prevents a LiteLLM, bare/provider, or unrelated provider price from pricing an OpenRouter request.
3. For an `opencode-go/...` row, LiteLLM's own entry for that subscription, `opencode_go/<id>`, before anything below. It carries one rate per model: where OpenCode charges less off-peak (DeepSeek), the table's rate is the peak one, so this fallback can read high.
4. For every other provider, and an `opencode-go` id without such an entry, exact match on the upstream id (everything after the first `/`).
5. The upstream id with its own leading path segments progressively stripped (`openai/gpt-4o-mini` → `gpt-4o-mini`).
6. Common LiteLLM prefix forms of each candidate from 4–5 (`anthropic/<id>`, `openai/<id>`, `xai/<id>`, `gemini/<id>`, `vertex_ai/<id>`, `openrouter/<id>`), never an OpenRouter catalog entry. Every bare candidate is tried before any prefixed one.
7. Effort/thinking tier suffix fallback: for Antigravity or Gemini-family models, strip a trailing `-high`, `-medium`, `-low` or `-tiered` (optionally preceded by `-thinking`), then a trailing `-thinking` or `-thought`, on the segment (`gemini-3.7-flash-high` → `gemini-3.7-flash`).
8. Preview suffix fallback: for Antigravity or Gemini-family models, try candidate with `-preview` appended (`gemini-3-flash` → `gemini-3-flash-preview`) or stripped.

No match → `cost` stays `NULL` and the row is reported as unpriced. **Never fabricate a rate.**

## Cost formula

`prompt_tokens` is the **total** input count including cache reads/writes ([database.md](./database.md)), so:

```text
uncached_input = prompt_tokens − cache_read_input_tokens − cache_creation_input_tokens   (floor 0)
cost = uncached_input × input_rate
     + cache_read_input_tokens × cache_read_rate
     + cache_creation_input_tokens × cache_creation_rate
     + completion_tokens × output_rate
```

A table entry missing a cache-read or cache-creation rate falls back to the plain input rate for that component (an upstream without cache pricing bills cached input as normal input). `NULL` token fields count as 0 in the formula; a row whose token fields are **all** `NULL` (no usage reported) has `cost = NULL`.

**A list price the upstream states wins.** OpenCode puts `usage.opencode.list_cost` on every answer: what the request comes to at the model's price, with peak hours and long-context rates applied, which this table cannot do. The log row stores that number instead of the formula's, for `opencode-go` and for a custom endpoint pointed at OpenCode. It is still a list price, so it means the same as every other `cost` here. OpenCode's `usage.cost` beside it is the amount charged, `0` within a Go subscription, and is not used for the row. When a Messages-format answer is converted for a Chat Completions client, the `opencode` object is carried over. A negative figure, or one above 1,000 USD for a single request, is ignored, because spend limits add these numbers up. Without a usable `list_cost` the matching and formula above apply.

## Storage & backfill

- `request_logs.cost` (`DOUBLE PRECISION`, USD, nullable) is computed **at write time** inside `log_request` — one choke point for every logging call site. A pricing failure degrades to `NULL` cost; it never fails the log write or the request. When the Chat Completions transport already resolved the served model's price for the response's `usage.cost` (§ Cost in the response), it hands that resolved price to the log row, and `log_request` applies the formula with it instead of resolving again — so the row and the response cannot disagree across a table refresh.
- Rows from before the column existed (or unpriced at write time) have `NULL` cost. `GET /api/usage/summary` and the Logs page reads (`GET /api/logs`, `/api/logs/facets`, `/api/logs/export`) re-price those rows **at read time** with the same shared resolver, so history isn't blank; the stored column is never rewritten. The summary's totals report `cost_known_requests` next to `requests`, so the unpriced share of the range is visible.

## Cost in the response

`POST /openai/v1/chat/completions` — and the same route on every group endpoint, `/g/<slug>/openai/v1/chat/completions` — reports the request's estimate to the client as `usage.cost`, a USD number, in the field OpenRouter uses. It is the same estimate `request_logs.cost` gets for that request ([api.md](./api.md) § Cost in usage has the wire details):

- **Same inputs.** The price is resolved once per request, for the served candidate's canonical `provider/upstream` id (the expanded target, never a group alias), through the model matching chain above. The formula is § Cost formula. The token numbers are the ones logging captures from that same `usage` object. The transport passes the resolved price to the log row, so the response's `cost` and the row's `cost` are one computation over the same numbers.
- **An estimate, not a charge.** Subscription (OAuth) traffic is priced at the same list rates as everywhere else on this page. The number says what the request would have cost through the provider's API. It is not money the operator paid, and it is not an invoice line.
- **`null` means unknown.** No price table loaded yet, no match for the model, or a `usage` object with no token counts gives `"cost": null`. It is never `0` as a guess. A response with no `usage` object at all gets none added; the proxy never fabricates a usage object to carry the field.
- **An upstream's own figure wins.** When the upstream already put a numeric `usage.cost` in the object (a custom provider pointed at OpenRouter, for example), the proxy leaves it untouched: it is the upstream's real charge, and replacing it with a list-price estimate would be less accurate. `request_logs.cost` keeps the list-price figure (§ Cost formula), so the dashboard and spend limits stay on one consistent basis. On OpenCode Go the response therefore reads `0`, the amount charged, while the row holds the list price. For these requests the response and the row may differ, by design.
- **Never on the critical path.** The price comes from the in-process memo / in-process cache only, the same read `log_request` does. No network fetch, no database read. Any failure there yields `null`, and the response is otherwise unchanged.

Out of scope: the `/anthropic` surface, `/openai/v1/responses` (both its native and conversion paths) and `/models` carry no cost field. Their requests are still priced into `request_logs.cost`.

## Per-key spend limits

`api_keys` carries three optional limit fields ([database.md](./database.md), [auth.md](./auth.md)):

| Field | Meaning |
|-------|---------|
| `spend_limit` (`DOUBLE PRECISION`, nullable) | USD ceiling; `NULL` = unlimited |
| `spend_limit_interval` (`daily` \| `weekly` \| `monthly` \| `total`, default `monthly`) | Reset window: UTC day / ISO week (Mon 00:00 UTC) / 1st of month 00:00 UTC / never. An unrecognized stored value reads as `monthly` |
| `spend_limit_include_oauth` (0/1, default 1) | Whether builtin-provider (subscription OAuth) traffic counts toward the limit; every other provider (custom endpoints, CLI providers) always counts |

Enforcement lives in the API-key auth middleware, only when `spend_limit` is set and only for **POST** requests (chat/completions, responses, audio/transcriptions, messages, count_tokens — `GET /models` stays free so a blocked client can still see its catalog): sum `cost` over that key's rows since the window start (excluding builtin providers when `include_oauth = 0`); at or over the limit → **429** with `code: "spend_limit_exceeded"` (Anthropic surface: `rate_limit_error` type), before any upstream call. Each refusal logs one `request_logs` row (`error_code: "spend_limit_exceeded"`, `provider` `"unknown"`, no model, no token fields, no cost). Notes:

- The check reads only stored `cost` values (one indexed `SUM`), so `NULL`-cost rows don't count toward limits.
- The window sum runs behind a 60s in-process memo per key and limit setting (a storage failure is never memoized), so a busy key does not add an aggregate query to every request; the admin keys list reads the sum uncached.
- Fail-open on infrastructure error (a database hiccup must not take the proxy down), fail-closed on a real over-limit read — consistent with the rate-limit guardrail in `CLAUDE.md`.
- `total` never resets but is still bounded by the `request_logs` retention sweep (90 days by default) — spend older than retention ages out of the sum. Documented limitation.
