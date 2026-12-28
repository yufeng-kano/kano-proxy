# Public LLM API

## Base URLs

Replace `<your-domain>` with the hostname you serve the proxy on (see [deployment.md](./deployment.md)). The admin UI shows the bases derived from its own origin — nothing is hard-coded to a specific domain.

| Protocol | Base URL (client setting) |
|----------|---------------------------|
| OpenAI-compatible | `https://<your-domain>/openai/v1` |
| Anthropic Messages | `https://<your-domain>/anthropic` |
| OpenAI-compatible, one model group | `https://<your-domain>/g/<group-slug>/openai/v1` |
| Anthropic Messages, one model group | `https://<your-domain>/g/<group-slug>/anthropic` |

Local:

| Protocol | Base URL |
|----------|----------|
| OpenAI | `http://127.0.0.1:8787/openai/v1` |
| Anthropic | `http://127.0.0.1:8787/anthropic` |
| Group endpoints | `http://127.0.0.1:8787/g/<group-slug>/…` (same two shapes) |

The **shared** bases accept only `provider/model` ids. Each **model group** ([providers.md](./providers.md) § Model groups) is its own virtual endpoint under `/g/<slug>/` accepting only the model names that group defines — see "Group endpoints" below. Admin UI and management JSON live under `/` and `/api/*` (not under these bases).

## Authentication

All LLM routes require a **project-issued** API key:

```http
Authorization: Bearer sk-kano-proxy-...
```

Also accepted (Anthropic-style):

```http
x-api-key: sk-kano-proxy-...
```

Upstream OAuth tokens never appear in client requests.

Displayed key prefixes (admin UI "Keys" list) store the **first 20 characters** of the plaintext key — the `sk-kano-proxy-` constant (14 chars) plus 6 distinguishing characters — so two keys are visually distinguishable in the list. Some already-issued rows store only the 14-character constant and display identically to each other; that is cosmetic, not a security issue — the full key is hashed and compared in full on every request.

## OpenAI surface

### `POST /openai/v1/chat/completions`

Supported fields:

| Field | Behavior |
|-------|----------|
| `model` | Required. `provider/model` on this shared base; on a group endpoint, one of that group's model names (see "Model routing" and "Group endpoints") |
| `messages` | Required |
| `stream` | boolean; default false |
| `max_tokens` / `max_completion_tokens` | Forwarded as provider max output for `grok`, `claude-code`, and `antigravity` (as Gemini `generationConfig.maxOutputTokens` — dropped for a Gemini model that also carries tools or a response schema, per [providers.md](./providers.md) § Antigravity). **Never forwarded to `codex`** — the ChatGPT Codex backend rejects a top-level `max_output_tokens` with HTTP 400 `"Unsupported parameter"` for every verified OAuth model, so the field is accepted from the client but intentionally dropped before the upstream Responses call |
| `tools` | Forwarded via adapter |
| `tool_choice` | Forwarded via adapter. For `codex`, mapped to the Responses flattened shape: `"auto"` / `"none"` / `"required"` pass through as the same string; `{type:"function", function:{name}}` → `{type:"function", name}`; when omitted but `tools` is present, defaults to `"auto"`; when omitted and no `tools`, omitted upstream (the backend rejects `tool_choice` without `tools`) |
| `response_format` | `json_schema` → Anthropic `output_config.format` for `claude-code` / custom `format=anthropic` (the current field; Anthropic rejects the retired top-level `output_format` with `400 This field is deprecated`), Responses `text.format` for `codex`, verbatim for custom `format=openai`; `json_object` is dropped on the Anthropic conversions |
| `reasoning_effort` | optional string (see below) |
| `stop` | string or string[]; forwarded to `grok`, as Anthropic `stop_sequences` to `claude-code`, and as Gemini `generationConfig.stopSequences` to `antigravity`. Dropped for `codex` — the Responses API has no equivalent |
| `prompt_cache_key` | optional string, official OpenAI Chat Completions field. Forwarded to `codex`'s Responses `prompt_cache_key` when non-empty, **shortened to OpenAI's 64-char limit** first (see below); for `codex` it also feeds the `session_id` header, which is fitted to the **same** 64-char limit (the backend validates that header under the `prompt_cache_key` name), and the reasoning-replay session fallback, which keeps the full key because it never leaves the server. For `antigravity` it becomes the CloudCode `sessionId` (shard affinity, [providers.md](./providers.md) § Antigravity). **Not forwarded** to `grok` or `claude-code`; on `claude-code` its presence only selects the 1-hour message cache markers (§ Prompt cache). The `/anthropic` wire format has no such field — the conversion derives it from Anthropic `metadata.user_id` instead (see "Codex request/response shape") |
| `temperature` | `grok`: forwarded when sent; defaults to `1` when the client omits it (see "Grok sampling defaults" below). `claude-code`: forwarded when sent, clamped to Anthropic's `0–1` range (OpenAI's client-facing range is `0–2`), **but dropped entirely when thinking is on** (see "Sampling under thinking" below). `antigravity`: forwarded when sent as Gemini `generationConfig.temperature`, no default. `codex`: **ignored** — no sampling field is ever added to the Responses body. A **custom openai-format** provider forwards it verbatim, unclamped, no default |
| `top_p` | `grok`, `claude-code` and `antigravity`: forwarded only when the client sends it — no invented default (`antigravity` as Gemini `topP`). `claude-code` additionally drops it under thinking unless it falls in `[0.95, 1]` (below). `codex`: **ignored**, same as `temperature`. Custom openai-format: forwarded verbatim |
| image parts | Vision when upstream supports; Codex preserves the client's `image_url.detail` (`low` / `high` / `auto`) |
| `input_audio` parts | Accepted on this surface only, and only for providers whose upstream wire can carry audio — see "Audio input" below |
| `service_tier`, `speed` | `codex` keeps `service_tier` only when it is `"priority"` (Codex fast mode); custom `format=openai` forwards both verbatim with the rest of the body; the other adapters never send either. With the account's **Remove fast mode** on, `speed` and a `"priority"` `service_tier` are removed first ([providers.md](./providers.md) § Request edits) |
| `system` / `developer` messages | With the account's **Hide Claude Code identity** on, Claude Code's identity sentence is removed from them first, and `claude-code` adds none of its own ([providers.md](./providers.md) § Request edits) |

**Sampling under thinking (`claude-code`).** Anthropic rejects `temperature` and `top_k` while thinking is active, and accepts `top_p` only within `[0.95, 1]`; on the newest models (Opus 5 / Sonnet 5 / Fable 5 / Opus 4.8 / 4.7 and Mythos) any non-default sampling value is a `400` regardless of thinking. The `/openai/v1` → `claude-code` conversion turns a client `reasoning_effort` into `output_config: {effort}` (see `reasoning_effort` below), so a request combining an effort with a plain `temperature` would otherwise `400` on a pairing the client never asked for. The converter therefore **drops** `temperature` — and a `top_p` outside `[0.95, 1]` — whenever thinking is on, i.e. whenever `thinking` or `output_config` is present and `thinking.type` is not `disabled`. Values are dropped, not silently retuned into range. Requests with no thinking config keep whatever sampling the client sent (temperature still clamped to `0–1`). The native `/anthropic` passthrough is unaffected: there the client owns the body and its own `thinking`/sampling combination.

**Grok sampling defaults.** On `/openai/v1` (Chat Completions → `api.x.ai`), xAI documents no default `temperature`; a separate xAI surface (`/v1/responses`) was observed 2026-08-02 defaulting to `temperature 0.7` / `top_p 0.95`. Since Anthropic and OpenAI both document `1` as their own default, the OpenAI-surface `grok/*` path pins `temperature: 1` explicitly whenever the client sends none. The `/anthropic` → `grok` path uses Responses (below) and applies the same pin when the client omits temperature.

**Grok reasoning — two upstream surfaces.**

| Client surface | Upstream | Reasoning shape |
|----------------|----------|-----------------|
| `/openai/v1` → `grok` | `api.x.ai` Chat Completions | `include_reasoning: true` → de-facto `reasoning_content` (DeepSeek/OpenRouter). Near-passthrough. |
| `/anthropic` → `grok` | `cli-chat-proxy.grok.com` Responses | `include: ["reasoning.encrypted_content"]` → Anthropic `thinking` **with** `signature` (= opaque `encrypted_content`). |

OpenAI-surface details: without `include_reasoning`, Chat Completions returns only `usage.completion_tokens_details.reasoning_tokens` as a count; with it, non-stream carries `message.reasoning_content` and streaming carries `delta.reasoning_content` before content/tool deltas. `completion_tokens` is already inclusive of reasoning tokens (and maps directly to Anthropic `output_tokens` on converted paths) — see [logging.md](./logging.md).

Anthropic-surface details (Claude Code / CC Switch): Responses `reasoning.encrypted_content` maps to `thinking.signature` (stream: `signature_delta`). Summary/text when present maps to `thinking` / `thinking_delta`. On a later turn, a validated assistant `thinking.signature` is replayed as a Responses `input` item `{type:"reasoning", encrypted_content}` — this proxy never invents Claude-native signatures. A session-scoped replay cache (keyed by API key id + **upstream model** + client `x-grok-conv-id` / `x-grok-session-id`, never cross-user/model) can re-inject the last turn's encrypted reasoning when the client omits the signature but continues the same session — see [providers.md](./providers.md). Upstream EOF without `response.completed` surfaces as Anthropic `event: error`, not a fabricated successful turn. Non-stream, that turn — or one the transport cut short before `response.completed` — returns `502` with `{"type":"error","error":{"type":"api_error","message"}}`, never the partial content as an `end_turn` message; a transport error after `response.completed` leaves the completed message as the answer.

**Opaque decode recovery.** If cli-chat-proxy returns HTTP 400 with `Could not decode the compaction blob` or `Could not decrypt the provided encrypted_content`, the adapter clears the session replay cache, strips `reasoning.encrypted_content` (and any `compaction` input items), and retries once on the same account. If that retry fails with the same decode error — or the body had nothing to strip — and the client sent sticky `x-grok-*` ids, it retries once more without those headers. Unrecovered failures return the original upstream 400.

**Thinking + tool_use ordering.** Upstream may emit `function_call` / `output_text` before `reasoning.output_item.done`. The SSE converter holds those events until the reasoning item finishes so `signature_delta` carries the final `encrypted_content` and still precedes `tool_use`. Closing thinking early (or emitting the preliminary blob from `output_item.added`) corrupts the assistant message that Claude Code fork/subagent workers inherit, which then fails the next turn with the compaction-blob 400 above.

**Thinking / effort on `/anthropic` → `grok`.** Honored (not ignored):

| Client signal | Upstream effect |
|---------------|-----------------|
| `thinking.type = "disabled"` | **Authoritative.** No `include`, no `reasoning` object (even if `output_config.effort` / `reasoning_effort` is present); response emits **no** thinking blocks |
| `thinking.type = "adaptive"` / `"enabled"` / `"auto"` | `include: ["reasoning.encrypted_content"]`; effort from `output_config.effort` or `reasoning_effort` (ceiling-clamped); default `medium` when neither is set |
| no `thinking` object, but effort present | Same as adaptive/enabled |
| no `thinking`, no effort | Include encrypted reasoning (agent-friendly default); no effort field |

Foreign / non-Grok `thinking.signature` values (Claude-native, GPT `gAAAA…`, provider-prefixed envelopes, low-entropy blobs) are **dropped** on convert — never forwarded as Responses `encrypted_content`. Only transport-valid Grok ciphertext is replayed.

`thinking.budget_tokens` is still **not** mapped to an effort ladder (effort-only). The OpenAI→Anthropic convert path used by `codex` / custom-openai is unchanged (unsigned `reasoning_content` → thinking; no signature).

> **xAI Chat Completions egress gate (verified 2026-08-02).** On the `/openai/v1` Chat Completions path, xAI strips plaintext `reasoning_content` on that path while still reporting `reasoning_tokens`. The `/anthropic` → Responses path uses opaque `encrypted_content` instead, which is what Claude Code needs for multi-turn thinking continuity and is not subject to that plaintext strip.

### Audio input

`/openai/v1/chat/completions` accepts the OpenAI / OpenRouter audio content part inside a user message:

```json
{"type": "input_audio", "input_audio": {"data": "<base64>", "format": "wav"}}
```

`data` is raw base64 or a `data:<mime>;base64,…` URL — when it is a data URL its own mime wins over `format`. Nothing else about the request changes.

**Per provider.** "Carries audio" below means the body this proxy builds for that provider has somewhere to put the part. It is not a promise that the model accepts it — that answer comes from upstream:

| Provider | Audio part |
|----------|------------|
| `antigravity` | Converted to a Gemini `inlineData` part (`mimeType` + base64). Gemini models answer from the audio and bill it as prompt tokens (~32 tok/s). A **Claude** model served behind Antigravity has no audio input, so that combination is an upstream rejection, not a proxy one |
| `grok` | Forwarded verbatim inside `messages` to `api.x.ai` — xAI decides |
| `opencode-go` | Forwarded verbatim in the near-passthrough body; the model decides |
| custom, `format=openai` | Forwarded verbatim in the near-passthrough body — the endpoint decides (this is how OpenRouter's audio-capable models are reached) |
| `codex` | **`400 unsupported_modality`.** The Responses input this proxy builds has no audio content type, and no OAuth Codex model accepts audio |
| `claude-code`, custom `format=anthropic` | **`400 unsupported_modality`.** Anthropic Messages defines no audio content block, so there is nothing to convert to |

The rejection is decided from the **highest-priority resolved target only** — the same rule the loop guard uses — before any upstream call, and is logged with `error_code: "unsupported_modality"` and `x-should-retry: false`. Audio is never silently dropped: it either reaches the upstream or the request fails loudly.

**`format` → mime, on conversion targets only.** `wav` → `audio/wav`, `mp3` / `mpeg` → `audio/mp3`, `m4a` / `mp4` → `audio/mp4`, `aac` → `audio/aac`, `flac` → `audio/flac`, `ogg` / `opus` → `audio/ogg`, `aiff` → `audio/aiff`. `m4a` is AAC in an MP4 container — what every Apple recorder produces — and the Gemini backend reads it as `audio/mp4`, so it does **not** map to `audio/aac`. An unrecognized `format` with no data-URL mime to fall back on is `400 unsupported_audio_format`, never a guessed mime — a wrong mime is a silent upstream misread. Passthrough providers (`grok`, custom-openai) never meet this validation: their body goes out as the client wrote it.

**`/anthropic` has no audio.** The Messages wire format defines no audio content block, so the Anthropic surface neither accepts nor converts audio — including for `antigravity`, whose Gemini upstream would happily take it. Audio goes on `/openai/v1`.

**Audio output is still out of scope**: no TTS, no `modalities: ["audio"]`. An inline audio part appearing in a *response* is surfaced the way an inline image is, as a data URI.

### Custom providers (`slug/upstream`, a user-defined endpoint)

`model` may also be `<slug>/<upstream_id>` for a user-defined custom endpoint (`docs/providers.md`). Resolution: split on the first `/`; if the prefix is a builtin `ProviderId` use the table above; otherwise look up `custom_providers` for the **authenticated user** by that slug — a miss (unknown slug, or a slug that belongs to a different user) is the same `400 invalid_model` as an unknown builtin. Behavior on `/openai/v1/chat/completions` depends on the provider's `format`:

| Custom `format` | Behavior |
|------------------|----------|
| `openai` | Near-passthrough to `{base_url}/chat/completions`: `model` rewritten to the bare upstream id and `stream_options.include_usage` forced to `true` (merged into any client `stream_options`, stream and non-stream — [logging.md](./logging.md) § Token usage capture), the rest of the client body forwarded **verbatim** — including `temperature`, `reasoning_effort` (unclamped, no provider ceiling), `response_format`, and any other field. This is a deliberate divergence from every built-in adapter. After a verbatim first send, a recognized unsupported-effort 400 may rewrite only `reasoning_effort` and retry once on the same account — see "`reasoning_effort`" below. |
| `anthropic` | Converted via the same shared OpenAI↔Anthropic converters `claude-code` uses (`openai_to_anthropic_messages` / `anthropic_to_openai_response`), sent to `{base_url}/v1/messages`. `reasoning_effort` is **dropped** on this surface (no `thinking`/`output_config` synthesized) — use the native `/anthropic` surface for full `thinking` control. |

Neither custom format maps `prompt_cache_key` to an upstream field: `openai` forwards it verbatim with the rest of the body, and on `anthropic` its presence only selects the 1-hour message cache markers (§ Prompt cache). See [providers.md](./providers.md) for the full endpoint-construction, auth-header, and SSRF-guard rules.

Streaming: SSE, OpenAI chunk shape, end-to-end without buffering entire completion.

### Codex request/response shape

- **System → `instructions`:** `role: "system"` messages are never sent as `input` items. Their text (in order, `"\n\n"`-joined for multiple system messages) becomes the top-level Responses `instructions` field instead; this applies whether the system message came from the OpenAI surface directly or from an Anthropic `system` block converted to an OpenAI system message on the `/anthropic` surface.
- **`store: false`:** every codex request sets `store: false` explicitly — the Responses API defaults to `store: true`, which this proxy does not want (no server-side conversation state is kept upstream).
- **`include: ["reasoning.encrypted_content"]`:** sent on every codex request, so the upstream actually returns its reasoning items. Combined with the reasoning replay cache (see [providers.md](./providers.md)), this is what lets a multi-turn agent keep its chain of thought across tool rounds — with `store: false` and no `include`, the upstream keeps no state and returns no reasoning, so every turn starts cold.
- **`parallel_tool_calls: true`** when the request carries `tools` (dropped when it does not — upstream rejects it without tools), so an agent can fan out several tool calls in one turn instead of serializing them.
- **`prompt_cache_key`:** forwarded when the client sends a non-empty string, after being **fitted to OpenAI's 64-character limit** — the Responses backend rejects anything longer with `400 Invalid 'prompt_cache_key': string too long`, and Claude Code's `user_<hash>_account_<uuid>_session_<uuid>` id is ~150 chars, so an unfitted key fails every `/anthropic` → `codex` turn. Fitting is deterministic, so the value stays stable for a conversation (which is the only property the upstream cache router needs): (1) a key ending in `_session_<uuid>` sends that bare 36-char uuid — the same value the Codex CLI puts in `session_id`; (2) any other key ≤ 64 chars is sent verbatim; (3) anything longer is sent as the SHA-256 hex of the key (exactly 64 chars) rather than truncated, so two long keys sharing a prefix cannot collide onto one cache shard. The **full** key is still what feeds the reasoning-replay session id and the `session_id` header — only the upstream body field is fitted. Account acquisition is deterministic (highest `priority`, then newest `created_at` — see [providers.md](./providers.md)), so the same upstream ChatGPT account normally serves every turn of a conversation, and a stable `prompt_cache_key` lets that account's upstream prompt cache actually hit. On the `/anthropic` surface — whose wire format has no such field — it is **derived from Anthropic `metadata.user_id`** (string, trimmed, non-empty, ≤ 256 chars — Anthropic's own limit — else no key): Claude Code sends `user_<hash>_account_<uuid>_session_<uuid>` there, stable for a whole session, which is exactly the per-conversation granularity OpenAI's cache routing wants. Without a stable key every Claude Code request hashes to the same shared static prefix (system prompt + tools) and whether a turn hits cache depends on which upstream shard it lands on. This is a client-supplied id translated between wire formats — never a server-invented one; no `metadata.user_id` ⇒ no derived key. The key (client-sent or derived) additionally becomes the reasoning-replay session fallback (see [providers.md](./providers.md)) and feeds the `session_id` header: client affinity headers win when present, then the key's trailing `_session_<uuid>` when it matches Claude Code's shape, then the raw key, then a per-request random UUID. The key is never logged, and it is never injected into a custom-openai provider's forwarded body — that body stays the client's verbatim JSON.
- **`reasoning_content`:** when the upstream reasoning summary stream (`response.reasoning_summary_text.delta`) carries text, it is surfaced using the de-facto `reasoning_content` extension field (the DeepSeek/OpenRouter convention — there is no first-party OpenAI field for this): as `delta.reasoning_content` on streamed chunks, and as `message.reasoning_content` on the non-stream completion. On the `/anthropic` surface this converts into a leading, **unsigned** Anthropic `thinking` content block — the same mechanism grok's `reasoning_content` uses (see the Grok reasoning note above and "Thinking blocks on the conversion path" below).
- **Upstream failures mid-turn (`response.failed` / `error` events):** the ChatGPT backend can end a Responses SSE turn with a `response.failed` or `error` event instead of `response.completed` (rate limit, content policy, backend fault, etc.). This proxy never fabricates a `200` completion for that. Streaming: a single OpenAI-shaped error line (`data: {"error":{"message","type":"upstream_error"}}`) replaces the rest of the turn and the stream ends immediately — no `finish_reason` chunk, no `[DONE]`. Non-stream: the adapter returns `502` with `{"error":{"message","type":"upstream_error"}}` instead of a completion built from a partial/empty turn. On the `/anthropic` surface, the same failure converts to an Anthropic `event: error` (`{"type":"error","error":{"type":"api_error","message"}}`) and the stream ends there.

### Claude Code streaming usage

`claude-code` requests made through the OpenAI surface (`stream: true`) convert the upstream Anthropic Messages SSE into OpenAI chunks. Usage is not known until the upstream stream reports it, so — like the codex converter above — it rides on the **final** chunk rather than an early one: prompt tokens come from `message_start` (`usage.input_tokens` plus `cache_read_input_tokens` / `cache_creation_input_tokens`, summed the same way the non-stream response does), completion tokens from `message_delta.usage.output_tokens` — and when `message_delta.usage` repeats the input-side fields (newer API revisions do), they are merged field-wise and re-summed, never assigned straight into the total, because `input_tokens` there is the *uncached* count — and the combined `{prompt_tokens, completion_tokens, total_tokens}` is attached to the last chunk (the one carrying `finish_reason`) whenever any of those counts were seen. An upstream Anthropic `event: error` mid-stream converts to an OpenAI-shaped error line and ends the stream — no trailing `finish_reason` chunk, no `[DONE]`.

### Usage cache details on converted responses

Wherever this proxy **builds** an OpenAI-shaped `usage` object (claude-code / custom-anthropic conversions, codex Responses conversions — stream final chunk and non-stream alike), it attaches the upstream cache numbers instead of discarding them: `prompt_tokens_details.cached_tokens` (official OpenAI field; from Anthropic `cache_read_input_tokens` or Responses `input_tokens_details.cached_tokens`) and, for Anthropic-shaped upstreams only, a `cache_creation_input_tokens` extension field alongside it. `prompt_tokens` remains the cache-inclusive total.

Conversely, when building an Anthropic-shaped `usage` from an OpenAI upstream that reported `prompt_tokens_details.cached_tokens` (`/anthropic` → grok / codex / custom `format=openai`), the converted usage reports proper Anthropic semantics: `input_tokens` excludes the cached share, which appears as `cache_read_input_tokens`.

Pure passthrough paths (`grok`, `opencode-go` and custom `format=openai` on `/openai/v1`; native `/anthropic` passthroughs) never rewrite upstream token counts. The one addition on `/openai/v1/chat/completions` is `usage.cost` (next section); native `/anthropic` passthroughs get nothing added. These numbers also feed `request_logs` for the admin dashboard (see [logging.md](./logging.md)).

### Cost in usage

`/openai/v1/chat/completions` and `/g/<slug>/openai/v1/chat/completions` add the request's estimated USD cost as `usage.cost`, OpenRouter's field, so a client that shows OpenRouter spend shows this proxy's the same way. The value is the estimate `request_logs.cost` stores for that request — same resolver, formula and token numbers; semantics, `null` cases and the OAuth list-price caveat are in [pricing.md](./pricing.md) § Cost in the response. It applies to every adapter on this surface: the conversion paths (`claude-code`, custom `format=anthropic`, `codex`, `antigravity`) and the pure passthroughs (`grok`, `opencode-go`, custom `format=openai`, and a CLI tunnel provider). OpenCode Go reports a `usage.cost` of its own, `0` while the plan covers the request, and an upstream's own figure wins.

- **Non-stream:** a `2xx` JSON body whose top-level `usage` is an object gets `cost` inserted into it. The body is re-serialized for that, keeping every other key, value and key order. A body that does not parse, an error status, or a body with no `usage` object is returned exactly as before.
- **Stream** (and an event-stream body answering a non-stream request): every `data:` chunk whose top-level `usage` is an object gets `cost` — in practice the final usage chunk, the one the converters attach and `stream_options.include_usage` produces. When an upstream repeats usage on several chunks, each gets the cost of the usage it carries, and the last one matches the logged row, because logging keeps the last usage seen. Only that line is re-serialized. Every other line passes through byte-for-byte, but each line is now forwarded whole: a partial line is held until its newline arrives, so chunk boundaries can move to line ends. The hold is bounded at 256 KiB; a longer line is forwarded as it arrives and never annotated. Nothing beyond that one line is ever buffered, and backpressure and cancellation are unchanged.
- **Upstream-supplied cost:** a `usage` object that already carries a numeric `cost` is left untouched — the upstream's real figure is never overwritten. `request_logs.cost` still records the list-price figure ([pricing.md](./pricing.md)).
- **Unpriced:** `"cost": null`, never `0`. No `usage` object is ever created just to carry it.
- **Never a failure:** the price comes from the in-process table only. A missing table or any pricing error gives `null`, never an error or a delay.

Not on `/anthropic`, not on `/openai/v1/responses` (the Responses conversion dispatches Chat Completions internally, without this annotation), and not on `/models`.

### `POST /openai/v1/responses`

**Memory and flow control.** Native streaming Responses events pass through as bytes without buffering a whole line. Only proxy-generated OpenAI error lines are buffered for rewriting, up to 64 KiB; an oversized proxy error becomes a bounded `response.failed` error. Other provider/protocol converters assemble parsed SSE lines from fragments once, with a 16 MiB UTF-8 byte limit per line, and cancel the upstream on overflow rather than exhaust memory or silently drop data. This is an event parsing limit, not an HTTP request-size limit; native Responses passthrough has no corresponding line-size limit. Converter reads follow downstream demand, and cancellation stops upstream reads. Whole-response non-stream APIs still require memory proportional to the collected output.

OpenAI **Responses API** ingress — the wire the Codex CLI speaks (`wire_api = "responses"` has been its only value since early 2026; see the docs-site Codex CLI page) and what OpenAI SDK `client.responses.create` sends. Same auth, model ids, group mounts (`/g/<slug>/openai/v1/responses`), routing, failover, spend limits, loop guard, and logging as Chat Completions. Two paths, decided per request from the resolved candidate list:

**Native path — every candidate is `codex`.** The client's Responses body goes upstream to `/codex/responses` as-is, after the same fix-ups the Chat path applies (see "Codex request/response shape"): `model` rewritten to the upstream id; `store: false` and `stream: true` forced; `role: "system"` input items hoisted into `instructions` (appended after the client's own `instructions`, `"\n\n"`-joined); `include` guaranteed to carry `reasoning.encrypted_content`; `reasoning.effort` validated and clamped to `xhigh`; `call_id`s over 64 chars shortened consistently across `function_call` / `function_call_output` / `custom_tool_call` / `custom_tool_call_output`; `prompt_cache_key` fitted to 64 chars (and feeding the `session_id` header as on the Chat path); `tool_choice` and `parallel_tool_calls` dropped when there are no `tools`; `service_tier` kept only when `"priority"`, and dropped then too when the codex account's **Remove fast mode** is on ([providers.md](./providers.md) § Request edits, which also covers **Hide Claude Code identity** on `instructions` and system/developer input items); the rejected-field list stripped. Everything else — `input` items including client-echoed `reasoning` items with `encrypted_content`, hosted tools such as `web_search`, `namespace` tool groups, `text`, `parallel_tool_calls`, `client_metadata` — passes through untouched, so a Codex CLI turn reaches the ChatGPT backend in the shape the CLI itself would send. The upstream SSE is relayed byte-for-byte (`event:` lines included). The **reasoning replay cache is not used** here: a Responses client echoes the previous turn's reasoning items itself, as the Codex CLI does, and the proxy must not inject a second copy. `response.model` echoes the upstream model id, same as the Chat path's converted chunks. In-stream failures raised by dispatch itself (pool exhaustion, upstream non-2xx, stall — see "In-stream errors") are rewritten from the OpenAI error line into a `response.failed` event so a Responses client sees a well-formed terminal event. **Non-stream** (`stream: false`): the SSE is collected and the `response.completed` event's `response` object is returned as JSON; a `response.failed` / `error` turn returns `502 {"error":{"message","type":"upstream_error"}}`, never a fabricated success.

**Conversion path — any other target** (`claude-code`, `grok`, `antigravity`, `opencode-go`, custom providers, or a group mixing codex with anything else). The request converts to the internal Chat Completions shape, dispatches exactly like `/openai/v1/chat/completions` (every adapter unchanged — a codex target inside a mixed group goes through the existing Chat → Responses adapter, replay cache included), and the Chat result converts back to Responses events / object. A `claude-code` or custom `format=anthropic` target gets the proxy-placed `cache_control` breakpoints described under "Prompt cache" — the Codex CLI resends the whole conversation every tool round, so without them every turn is a full-price prompt.

| Responses field | Chat Completions |
|---|---|
| `instructions` | leading `system` message |
| `input` string | one `user` message |
| `message` items (`user` / `assistant` / `developer` / `system`; the `{role, content}` shorthand too) | same-role messages, `developer` → `system`; `input_text` / `output_text` / `refusal` → text parts; on a `user` message, `input_image` (`image_url` string, or `{image_url, detail}`) → `image_url` part (assistant, system and developer messages keep their text only) |
| `function_call` | assistant `tool_calls` entry (`id` = `call_id`); consecutive calls, and an assistant text immediately before them, merge into one assistant message |
| `function_call_output` | `role: "tool"` message (`tool_call_id` = `call_id`); text parts joined, non-text parts dropped |
| `custom_tool_call` / `custom_tool_call_output` | as the function items, with arguments `{"input": <string>}` |
| `reasoning` items | dropped — Chat has no carrier, and the `encrypted_content` belongs to a different provider anyway |
| hosted call items (`web_search_call`, …) | dropped |
| `item_reference` | `400 unsupported_field` (needs server-side state) |
| `tools[].type = "function"` | `{type:"function", function:{name, description, parameters, strict}}` |
| `tools[].type = "namespace"` | flattened: each inner tool becomes a function named `<namespace>__<name>`; a call to it converts back into a `function_call` carrying `namespace` and the bare `name` — the two fields the Codex CLI resolves a tool by |
| `tools[].type = "custom"` | function with a single required string parameter `input` |
| `tools[].type = "web_search"` / `"web_search_preview"` | replaced by a plain function tool `web_search` whose description says web search is unavailable for this model (see below) |
| other hosted tools (`image_generation`, `file_search`, `code_interpreter`, `computer_use_preview`, `mcp`, `local_shell`, `shell`) | dropped |
| `tool_choice` | `auto` / `none` / `required` verbatim; `{type:"function", name}` → nested shape (flattened name); `allowed_tools` and hosted-tool choices → `auto` |
| `text.format` `json_schema` / `json_object` | `response_format` |
| `text.verbosity` | dropped |
| `reasoning.effort` | `reasoning_effort` (validated as on Chat; `reasoning.summary` ignored) |
| `max_output_tokens` | `max_tokens` |
| `temperature`, `top_p`, `stream`, `prompt_cache_key`, `parallel_tool_calls` | same field |
| `previous_response_id`, `conversation`, `background: true` | `400 unsupported_field` — this proxy stores nothing upstream (`store: false` everywhere), so there is no state to continue from |
| `store`, `include`, `truncation`, `metadata`, `user`, `safety_identifier`, `service_tier`, `client_metadata` | dropped |

Unsupported input-content parts (`input_file`, `input_audio`, and an `input_image` with no `image_url`, such as a `file_id` reference) are `400 unsupported_field` rather than silently dropped, for the same reason the audio guard above rejects rather than answers as if the part were silence.

**Web search on the conversion path.** The Codex CLI attaches a hosted `web_search` tool to every request by default (`web_search = "cached"` is its default mode, and its provider capabilities default `web_search: true` for custom providers). Rejecting the request would break the CLI out of the box; silently dropping the tool would leave the model unaware it ever had one. The proxy instead exposes a **stub function tool** named `web_search` whose description states that web search is not available for this model through the proxy. If the model calls it anyway, the **client** answers, not the proxy: the Codex CLI feeds `unsupported call: web_search` back to the model as the tool result and the agent loop continues (codex-rs `core/src/tools/registry.rs`). The proxy never fabricates a tool result or a model message. Setting `web_search = "disabled"` in the Codex config removes the tool entirely.

**Output conversion (stream).** Chat chunks become the standard Responses event sequence, each event carrying a `sequence_number`: `response.created` → `response.in_progress` → per output item `response.output_item.added` … `response.output_item.done` → `response.completed`. `delta.reasoning_content` becomes a `reasoning` item with a `summary_text` part (`response.reasoning_summary_part.added` / `response.reasoning_summary_text.delta` / `…text.done` / `…part.done`); `delta.content` a `message` item with an `output_text` part (`response.content_part.added` / `response.output_text.delta` / `…text.done` / `…part.done`); `delta.tool_calls` a `function_call` item (`response.function_call_arguments.delta` / `…done`) — or a `custom_tool_call` item for a `custom` tool, emitted whole when the turn ends. Chat upstreams stream tool calls one at a time, so a new tool-call header closes the previous `function_call` item; an argument delta arriving for an already-closed item cannot be re-streamed and is dropped. Item ids (`rs_…`, `msg_…`, `fc_…`, `ctc_…`) and the response id (`resp_…`) are generated per response — protocol chrome, not product data. `finish_reason: "length"` ends as `response.incomplete` with `incomplete_details.reason: "max_output_tokens"`. Usage from the final chunk maps to `usage.input_tokens` / `output_tokens` / `total_tokens`, with `input_tokens_details.cached_tokens` and `output_tokens_details.reasoning_tokens` when reported (absent otherwise, never zero-filled). An in-stream OpenAI error line (upstream failure, pool exhaustion, stall frame — see "In-stream errors") becomes `response.failed` with `response.error.{code, message}` and ends the stream. Keepalive comments are re-applied on the converted stream. **Non-stream:** the Chat completion object converts to one Response object with the same item shapes; HTTP errors keep their status and the OpenAI error envelope.

**Gemini function-call signatures on the Responses conversion path.** Gemini 3 requires each returned `functionCall.thoughtSignature` to be replayed unchanged on the matching function call in the next turn. Chat Completions has the proxy extension `tool_calls[].thought_signature`, but Responses has no portable field that the Codex CLI preserves for a custom provider. When a converted Chat tool call carries that extension, the proxy therefore emits an empty `reasoning` item immediately before the call, with `encrypted_content` set to a namespaced proxy marker containing that call's `call_id` and signature. The Codex CLI echoes that item on the next request; the request converter recognizes only this marker, removes it from ordinary reasoning handling, and restores the signature onto the matching Chat tool call. This is stateless transport metadata, not reasoning text or an OpenAI encrypted reasoning blob. Stream and non-stream output use the same marker, one per signed call, so parallel calls cannot exchange signatures; unrelated `reasoning.encrypted_content` remains ignored on the Chat conversion path.

`GET /openai/v1/responses/{id}`, `DELETE`, `cancel`, `input_items`, and `compact` do not exist: nothing is stored, so there is nothing to fetch. The Codex CLI does not need them against a custom provider — its REST path never sends `previous_response_id` (only its WebSocket transport does, and custom providers default to `supports_websockets = false`), and remote compaction is only enabled for OpenAI's own endpoints, so it compacts locally.

### `GET /openai/v1/models`

Returns OpenAI-style `{ object: "list", data: [...] }` for providers the key owner has bound. Ids are `provider/upstream_id`. Model groups are **not** listed here (they live on their own endpoints — each group's `GET /g/<slug>/openai/v1/models` lists its model names; see "Group endpoints"). Claude Code, Grok and OpenCode Go come from live upstream `/models` (OpenCode Go's chat models only); Antigravity from `v1internal:fetchAvailableModels`, ids verbatim and empty on failure (see [providers.md](./providers.md) § Antigravity). Codex comes from the ChatGPT `backend-api/codex/models` endpoint, falling back to the public catalog mirrors in order when that call fails (see [providers.md](./providers.md)). Empty for a provider when the user has no usable account for it. The user's custom providers are appended after the builtins — manual list, or live + cache + fallback for `models_mode=auto` (see [providers.md](./providers.md)).

### `POST /openai/v1/audio/transcriptions`

OpenAI-compatible Speech-to-Text audio transcription endpoint.

Request shape: `multipart/form-data`
- `file`: audio file binary (required)
- `model`: required. `provider/model` on this shared base; on a group endpoint, one of that group's model names (see "Model routing" and "Group endpoints")
- `language`: optional ISO-639-1 code
- `prompt`: optional text
- `response_format`: optional (`json`, `text`, `srt`, `verbose_json`, `vtt`), default `json`
- `temperature`: optional float
- `timestamp_granularities[]`: optional array (`word`, `segment`)

**Provider support:**
- **Custom providers with `format=openai`:** `model` is rewritten to the bare upstream model id; `file` and all other form fields are forwarded verbatim to `{base_url}/audio/transcriptions`. Upstream responses (JSON, verbose JSON, plain text, SRT, VTT) and HTTP statuses pass through directly.
- **Built-in subscription providers (`claude-code`, `codex`, `grok`, `antigravity`, `opencode-go`) and custom providers with `format=anthropic`:** rejected with `400 unsupported_modality` ("audio transcription is not supported by \"<provider>\" — only custom OpenAI-format providers support the audio/transcriptions endpoint").

## Anthropic surface

Same providers as the OpenAI surface. Model id is always `provider/upstream` (not bare).

Every row below describes the body **after** the candidate's account switches have run: **Remove fast mode** drops top-level `speed`, **Hide Claude Code identity** drops Claude Code's identity sentence from `system` and keeps `claude-code` from adding its own, and **Keep prompt cache for 1 hour** sends every `cache_control` marker with `ttl: "1h"` ([providers.md](./providers.md) § Request edits). All are off by default, and the same switches apply on the OpenAI surface.

### `POST /anthropic/v1/messages`

| `model` provider | Behavior |
|------------------|----------|
| `claude-code` | Anthropic Messages **passthrough** to Claude Code OAuth upstream: auth inject, fixed Claude Code system line added unless the client's system already opens with it (identical string every time, after a leading billing-header block; see [providers.md](./providers.md) § Claude Code), `anthropic-beta` = the client's list **verbatim** plus only the two OAuth-required betas (see [providers.md](./providers.md) "Base betas"), **`cache_control` never rewritten** (block- or top-level). Upstream `model` field is the bare id after the prefix. A retired top-level `output_format` is moved to `output_config.format` when the body has no `output_config.format` of its own (Anthropic now `400`s the old spelling; clients built on older SDKs still send it). When the (patched) request body contains an `output_config` key, `effort-2025-11-24` is added to the outgoing `anthropic-beta` header automatically (deduped against client-supplied betas) so upstream honors `output_config.effort`; clients that already send that beta are not double-added. |
| `grok` | Anthropic Messages → xAI **Responses** (`cli-chat-proxy.grok.com/v1/responses`) → Anthropic Messages. Streaming conversion includes **text, signed `thinking`, and `tool_use`**. `thinking.signature` ↔ Responses `reasoning.encrypted_content`; stream emits `signature_delta`. Tools / vision / structured output (`output_config.format` json_schema, or the retired `output_format` spelling — both read) convert; **`stop_sequences` is dropped** (Responses has no Chat Completions `stop` equivalent — same as codex). Anthropic `cache_control` stripped. Optional client headers `x-grok-conv-id` / `x-grok-session-id` / `x-grok-turn-idx` forwarded when present; never synthesized. Thinking/effort rules and the reasoning replay cache: see "Grok reasoning" above and [providers.md](./providers.md). The degenerate tool-call loop guard still applies (this is a conversion path, not Claude-native passthrough). |
| `codex` | Convert Messages → internal Chat Completions shape → existing provider adapter → convert response/SSE back to Anthropic Messages. Streaming conversion includes **text and `tool_use`** (`input_json_delta` from OpenAI `tool_calls` argument chunks) so Claude Code / CC Switch can complete tool rounds. The codex streaming converter maps Responses events (`response.output_item.added` → tool_call header, `response.function_call_arguments.delta` → argument fragments, `response.output_item.done` as fallback when no deltas were seen) onto OpenAI `tool_calls` chunks, with `call_id` as the tool id so replayed history matches `function_call_output.call_id`. `stop_sequences` forwards as OpenAI `stop`; `system` blocks are joined with a blank line. Anthropic `cache_control` has no equivalent → **stripped on convert**; instead, client `metadata.user_id` is translated to the Responses `prompt_cache_key` / stable `session_id` for upstream cache affinity (see "Prompt cache" below and "Codex request/response shape"). |
| `antigravity` | Anthropic Messages → Gemini `v1internal:generateContent` → Anthropic Messages. Converts **text, `thinking` (Gemini `thoughtSignature` ↔ `thinking.signature`, stream emits `signature_delta`), `tool_use`/`tool_result`, base64 images, `stop_sequences` (→ `stopSequences`)** and the sampling fields. Anthropic `cache_control` has no Gemini equivalent → **stripped on convert**. A tool call arrives as one complete `args` object per upstream frame, so its `input_json_delta` is emitted whole rather than in fragments. Client `metadata.user_id` becomes the CloudCode `sessionId` for shard affinity; never synthesized from message content when the client supplied one. The degenerate tool-call loop guard applies (conversion path, not Claude-native passthrough). |
| `opencode-go` | Native **passthrough** to `https://opencode.ai/inference/go/anthropic/v1/messages`, by the custom `format=anthropic` rules in the next row (no system prepend, no added betas, the one retry without Anthropic-defined tools), plus the conversation id Go requires (`x-opencode-session`, [providers.md](./providers.md) § OpenCode Go). OpenCode translates to the model's own API where that differs. |
| custom, `format=anthropic` | Native **passthrough** to `{base_url}/v1/messages`, same shape as `claude-code` (auth inject, `model` rewritten to the bare upstream id, `cache_control`/`thinking` never touched) but with **none** of the Claude-Code-OAuth specifics: no system prepend, no auto-added effort beta, no fixed base betas — `anthropic-beta` is forwarded verbatim from the client (or omitted) and `anthropic-version` defaults to `2023-06-01` only when the client sends none. One exception, a retry and not a first-send edit: when the endpoint answers `400` because an Anthropic-defined tool has no `input_schema`, the request is sent once more with those tools rewritten as under "Anthropic-defined tools" below ([providers.md](./providers.md) § Custom endpoints). |
| custom, `format=openai` | Same conversion path as `grok`/`codex` (`cache_control` stripped, tool/vision conversion identical), landing on the custom-openai adapter's `chat_completions()` instead of a builtin one. |

`model` **must** be `provider/upstream` (e.g. `claude-code/claude-opus-5`, `grok/grok-4.5`, or `<slug>/<upstream>` for a custom endpoint). Any bare id → `400` `invalid_model` — model-group names do not resolve on this shared base (a group is called through its own endpoint; see "Group endpoints"). A slug that doesn't match one of the caller's own custom providers is the same `400 invalid_model` as an unknown builtin — a custom slug never resolves cross-user.

Converted streams follow the Anthropic content-block contract: blocks are strictly
sequential (one open at a time, dense ascending indices, never reopened). Because an
OpenAI chunk stream may interleave text with a call's `arguments` — and may alternate
fragments between several `tool_calls[].index` values — the converter streams the first
tool call live, buffers interleaved text into its own block, and emits any further calls
complete at the end of the turn. `usage` is taken from the upstream final chunk
(`stream_options.include_usage`) when the provider reports it.

**Anthropic-defined tools: the bash and text editor tools become functions, the rest are dropped.** A tool definition that carries a `type` other than `"custom"` and no `input_schema` is one of Anthropic's own; its parameters are built into Claude and absent from the request. Two kinds reach the converter:

- **The bash and text editor tools** are client tools: the model only emits the call, and the client runs it. So the converter writes their parameters out from Anthropic's tool documentation (`convert/anthropic_client_tools.rs`) and converts each to a function under the client's own `name`, like a client-defined tool; a converted model calls it, and the client runs the call as it would Claude's. Only these exact versions, since a later one may change the parameters:
  - `bash_20241022`, `bash_20250124`: `command`, or `restart: true`.
  - `text_editor_20250429`, `text_editor_20250728`: `command` (`view`, `create`, `str_replace`, `insert`) and `path`, with `view_range`, `file_text`, `old_str`, `new_str`, `insert_line` and `insert_text` as the command needs them.
  - `text_editor_20241022`, `text_editor_20250124`: the same plus the `undo_edit` command, and `insert` takes its text in `new_str` (there is no `insert_text`).
- **Everything else is dropped:** the server-side tools (`web_search_*`, `web_fetch_*`, `code_execution_*` and future Anthropic-hosted tools), which no `grok`/`codex`/`antigravity` backend can execute, and the client tools whose parameters the converter does not write out (`computer_*`, `memory_*`, any bash or text editor version not listed). A fake empty-schema function would invite a call nobody can answer.

Client-defined tools (anything with `input_schema`, or no `type` / `type: "custom"`) still convert to OpenAI function tools; anything already OpenAI-shaped (`{function: {...}}`) passes through unchanged.

The native passthrough never applies this rule on its first send: `claude-code`, `opencode-go` and a custom `format=anthropic` endpoint get every tool as the client declared it, except the advisor tool off `claude-code` (§ "Advisor tool" below). An `opencode-go` or custom `format=anthropic` upstream that refuses one for its missing `input_schema` gets the rule on a single retry — [providers.md](./providers.md) § Custom endpoints.

**Images inside `tool_result` are re-attached as a follow-up message.** `grok`/`codex` have no Anthropic-style multi-part `tool` message; when a `tool_result` block's content contains `image` blocks, the converted `role: "tool"` message keeps the text parts plus a short placeholder line, and is immediately followed by one `role: "user"` message carrying the image(s) as `image_url` parts (same base64 → data URI / URL conversion used for regular user content). A `tool_result` with no images converts to the text-only `tool` message.

**Thinking blocks on the conversion path.**

- **`/anthropic` → `grok` (Responses):** leading `thinking` block **with** `signature` when upstream returned `encrypted_content` (stream: `thinking_delta` + `signature_delta` before `content_block_stop`). No signature is invented — absent encrypted content ⇒ no signature field. Round-trip: assistant `thinking.signature` → Responses `reasoning` input `encrypted_content`; thinking plaintext is not required for replay. `redacted_thinking` dropped. When `thinking.type=disabled`, no thinking blocks are emitted even if upstream sent reasoning.
- **`/anthropic` → `antigravity` (Gemini convert):** `thinking` block **with** `signature` whenever the upstream part carried a `thoughtSignature`; nothing is invented when it did not. The signature is echoed back as `thoughtSignature` on the next turn, which is what keeps multi-turn thinking valid — so unlike grok/codex there is no replay cache, the client can carry it itself. The signature goes out wrapped as `kano-proxy:gemini-sig:v1:<thoughtSignature>`; a replayed signature without that marker (Claude-native, Grok, a UUID from a group's fallback target) is dropped, and a turn's first unsigned `tool_use` is replayed with Google's `skip_thought_signature_validator` placeholder — see [providers.md](./providers.md) § Antigravity. `thinking.type=disabled` suppresses the blocks entirely.
- **`/anthropic` → `codex` / custom-openai (Chat Completions convert):** unsigned thinking from de-facto `reasoning_content` (`{type:"thinking", thinking:"..."}` — no `signature`). Streamed live when reasoning precedes text/tools; late fragments are buffered and flushed as one complete block at end of turn. Round-trip: thinking text → `reasoning_content` on the OpenAI-shaped assistant message; codex's Responses builder still ignores that plaintext field (the real chain of thought travels as opaque `encrypted_content` through the replay cache instead — see [providers.md](./providers.md)); custom-openai forwards it verbatim.

**Auto mode server-side safeguards (`safeguards` / `safeguard_results`).** In auto mode, Claude Code sends `anthropic-beta: dangerous-tool-use-2026-09-03` with a top-level `safeguards` array containing a `{"type":"dangerous_tool_use","classifier_context":...}` entry, and expects `safeguard_results` on the reply (non-stream top-level field, or `delta.safeguard_results` on the terminal `message_delta` SSE event).

- **Native Anthropic passthrough (`claude-code`, `opencode-go`, custom `format=anthropic`):** the route forwards all `anthropic-*` request headers (excluding any credential-like header) verbatim — and for `claude-code`, also relays the client's `User-Agent` and `x-stainless-*` fingerprint headers. Conversion routes (`antigravity`, `grok`, `codex`, custom `format=openai`) never receive these extra headers so header-sensitive upstreams such as Antigravity stay untouched. When a native upstream returns `safeguard_results`, it passes through unchanged.
- **Proxy-side classifier fallback when upstream omits `safeguard_results`:** whenever a `POST /anthropic/v1/messages` (or `/g/<slug>/anthropic/v1/messages`) request carries a `dangerous_tool_use` safeguard entry and a `2xx` response arrives without `safeguard_results` (all conversion upstreams, or a third-party `format=anthropic` endpoint that does not implement safeguards):
  - **No `tool_use` to judge** (either no `tool_use` blocks in the turn, or every tool name is outside `classifier_context.judge_only_tools`): the proxy attaches `safeguard_results` with `status.type = "available"` (empty `tool_uses`, or `"skipped"` for non-judged tools) at zero extra upstream cost.
  - **One or more `tool_use` blocks to judge:** streaming relays text, thinking, and `tool_use` deltas live and holds only the terminal `message_delta` (emitting SSE `: keepalive` comments while waiting) to run one non-stream safety classification call against the request's own routed candidates (the default model for that request, via `dispatch_chat_completions` with `reasoning_effort: "low"` and no `safeguards` field). The classifier evaluates every judged `tool_use` against `classifier_context` (`trusted_directories`, `rules`, `auto_mode.allow / soft_deny / hard_deny / environment`) and recent user intent, returning `evaluated` (`flagged` / `not_flagged` + optional `explanation`).
  - **Subagent review (`max_tokens: 0`):** Claude Code also sends a non-stream `max_tokens: 0` request whose trailing `assistant` message already holds the `tool_use` to review. On non-native paths (where upstreams reject `max_tokens: 0` or trailing assistant turns), and on `opencode-go`, which converts Messages for most of its models, the proxy runs the same classifier directly against those `tool_use` blocks and returns a valid Anthropic Message JSON carrying `safeguard_results`.
  - **Fail-closed:** any classifier error, timeout (25s), unparseable JSON, or missing `tool_use_id` produces `{"type":"unavailable","reason":"error"}` for that call so Claude Code prompts or denies rather than silently allowing an unreviewed action.

**Advisor tool (`advisor_20260301`): only `claude-code` runs it; everywhere else the proxy does.** Claude Code's `/advisor` declares `{"type":"advisor_20260301","name":"advisor","model":"<advisor model>"}` (optional `max_uses`, `max_tokens`, `caching`) under the `advisor-tool-2026-03-01` beta. Anthropic executes it server-side: the executor model pauses, the advisor model reads the transcript, and its advice comes back in the same assistant message as a `server_tool_use` block plus an `advisor_tool_result` block before the executor goes on. Only the `claude-code` provider has that server; every other provider is treated as not having it (custom endpoints of either format, CLI providers, `grok`, `codex`, `antigravity`, `opencode-go`), decided from the highest-priority resolved target like the passthrough rule above. So:

- **`claude-code`:** verbatim, as before. A group whose `claude-code` target fails over to another provider is not covered: the failover candidate gets the tool as sent, and only the conversion rule or the custom `format=anthropic` retry above deals with it.
- **Any other provider, when the request declares the advisor tool or its history carries advisor blocks** (`proxy/advisor.rs`), the proxy runs the advisor itself, in four parts.
  - **Executor request rewrite (first send, not a retry).** The advisor tool becomes a client tool under the same `name` with an empty-object `input_schema` and a description telling the model when to call it. In the history, each `server_tool_use` naming it becomes a `tool_use` with the same `id` and `input: {}`, and each `advisor_tool_result` becomes that id's `tool_result`: the advice text of an `advisor_result`, a fixed note for an `advisor_redacted_result` (Anthropic's encrypted advice, readable only by Anthropic), and `Advisor unavailable (<error_code>)` for an `advisor_tool_result_error`. The assistant message is split at the result, so every `tool_use` is answered in the very next `user` message; a result that ends its assistant message joins the following `user` message instead. The `advisor-tool-2026-03-01` token leaves `anthropic-beta`. Nothing else in the body changes. A request whose history carries advisor blocks but that no longer declares the tool gets the history rewrite alone.
  - **Consultation.** When the executor's turn calls the advisor tool, the proxy sends one Messages request for the tool's `model`, through the same API key and the same endpoint (global or the same group), so it routes, fails over and is logged exactly like a client request naming that model; on a group endpoint the tool's `model` must be one of the group's model names. The request log row belongs to whichever account served it; a `RequestPolicy` ([extensions.md](./extensions.md); the server binary installs none) sees the client's request once, consultation and continuations included. Body: the executor request's `system`, `tools` (rewritten) with `tool_choice: {"type":"none"}`, `metadata`, the rewritten history plus this turn's content so far, and a closing user instruction asking for advice only; `max_tokens` is the tool's `max_tokens`, else 16000. Thinking blocks are left out (their signatures belong to the executor's upstream), the advisor call itself too, and any other tool call of the turn, which has no result yet, becomes a text note of what the executor is about to run. The client's `cache_control` markers ride along in the history unchanged and none is added (Anthropic allows four), so the tool's `caching` option is not applied. It is sent with `stream: true`, so a long consultation never trips the first-byte timeout, and the advice is the streamed text. Bounded by 300s.
  - **Result.** The advisor's answer becomes `{"type":"advisor_tool_result","tool_use_id":<id>,"content":{"type":"advisor_result","text":<advice>,"stop_reason":<the consultation's>}}`. A consultation that fails becomes `"content":{"type":"advisor_tool_result_error","error_code":…}`, from the stream's `error` event type (`rate_limit_error` → `too_many_requests`, `overloaded_error` → `overloaded`, `not_found_error` → `model_not_found`, a too-long prompt → `prompt_too_long`) or, when the route answered before streaming, its status (400/404 → `model_not_found` for a model that does not resolve, 413, 429, 503/529 as above); `execution_time_exceeded` past the 300s bound, `unavailable` otherwise (an empty answer too, and a call the executor's turn ended inside, `max_tokens` say, which is never consulted on). The executor then goes on without advice. At most **five** consultations per client request, fewer when the tool's `max_uses` says so: past that the result is `max_uses_exceeded`, no consultation is sent, and continuations no longer carry the tool.
  - **Continuation.** A turn that called only the advisor is sent to the executor again: the same request plus this turn's assistant content (the call as a `tool_use`; a text or thinking block with nothing in it is not sent back) and a `user` message carrying the result as its `tool_result`, repeated for each further advisor call, at most seven executor rounds per client request. A turn that also called client tools is not continued: it ends as the executor ended it (`stop_reason: "tool_use"`), with the advisor's result already in it, and the client's next request carries it back (rewritten as above).
- **Streaming.** Everything is relayed live. The advisor call's `content_block_start` goes out as `server_tool_use` (same index and id, `input: {}`) and its input deltas are dropped. When the turn ends calling it, the terminal `message_delta` is held while the consultation runs, with `: keepalive` comments as usual, then the `advisor_tool_result` block goes out at the next index. Each round, and each consultation, ends at its `message_stop`, not at the upstream's EOF: a CLI tunnel can hold the connection open after the message, as a client reading the native stream never notices (waiting for EOF stalled the turn into the idle timeout, 2026-12-05). A continuation's `message_start` is dropped and its blocks are renumbered after the ones already sent, so the client sees one message; the last round's `message_delta` (its `output_tokens` summed across rounds) and `message_stop` end it. A continuation that fails ends the stream with its `error` event (§ In-stream errors). The turn's content blocks are kept in memory as they stream, since a continuation must send them back; this is the model's own output for that turn, bounded by `max_tokens`.
- **Non-stream** requests run the same loop on whole responses: one message whose `content` is every round's blocks in order, the last round's `stop_reason`, `output_tokens` summed.
- **Auto mode.** `safeguards` are taken off every executor round and applied once to the whole relayed message (the proxy-side classifier above), so the advisor call is never judged as a tool use. A `max_tokens: 0` review request gets the request rewrite alone.
- **`count_tokens`** on these providers gets the same request rewrite and nothing else.

### `POST /anthropic/v1/messages/count_tokens`

Parses the body the same way as `/v1/messages` — same `model` requirement, same `400` envelopes for invalid JSON / invalid model id. On a group endpoint (`/g/<slug>/anthropic/v1/messages/count_tokens`) the group model expands first and follows its resolved target's row below.

| `model` provider | Behavior |
|------------------|----------|
| `claude-code` | Passthrough to upstream `https://api.anthropic.com/v1/messages/count_tokens` with the same header construction as `/v1/messages` (OAuth bearer, `anthropic-version` default `2023-06-01`, beta header via `resolve_beta_header`), the bare upstream model id, and the same fixed Claude Code system line rule (added unless the client's system opens with it, after a leading billing-header block) and request edits as `/v1/messages`. Reuses the same account pool / bench-on-401/402/403/429 failover loop as `/v1/messages`. Never streams — always a non-stream JSON response, returned as-is on success or upstream error. |
| `antigravity` | Converts the body to Gemini and calls `v1internal:countTokens` with a bare `{"request": <gemini request>}` body — no CloudCode generate envelope (`userAgent`/`requestType`/`requestId`/`sessionId`) and no Claude `VALIDATED` toolConfig injection, all of which that endpoint rejects with a 400 (see [providers.md](./providers.md) § Antigravity). Answers `{"input_tokens": <totalTokens>}`. A **real upstream count**, not a local estimate (the endpoint ignores `tools` when counting, so tool schemas are undercounted). Same pool / failover loop. |
| `codex` | `200` with a **locally computed tiktoken count** (`o200k_base`, shared with custom-openai `estimate` mode): the server extracts text (system, message blocks, tool names/descriptions/schemas — for the bash and text editor tools, the description and schema the converter writes for them — plus `document` text/content blocks), runs `o200k_base` in process, adds message framing overhead and estimates `image` blocks from their decoded image header dimensions (`(w × h) / 750`, scaled to 1568px long edge, 85–1600 tokens; 1000 fallback when dimensions are unavailable). No ChatGPT-backend call, no account acquired, no tokens consumed. It counts the body as sent, so request edits do not apply ([providers.md](./providers.md) § Request edits). **Any failure degrades to `{"input_tokens": 0}`** — never an error status, because a failed count_tokens makes Claude Code fall back to probing with real `max_tokens: 1` generation requests in parallel (measured 2026-08-22; see the sentinel-zero row below). |
| `grok` | `200` with the **sentinel `{"input_tokens": 0}`**, no upstream call. xAI's subscription backend has no token-counting endpoint and no public tokenizer. Zero is deliberate: it is unmistakably "no data", where a local heuristic (chars/4) would be a plausible-looking fabricated number. Returning `400` here is worse than either — the client's fallback fires ~15–20 real `max_tokens: 1` generation requests in parallel, which burned real quota and (on Antigravity) tripped a provider-side account suspension (measured 2026-08-22). Quietly wrong display beats blasting the upstream — operator decision. |
| `opencode-go` | The same local `o200k_base` count as `codex`. OpenCode documents no counting endpoint, so for a model that is not OpenAI's this is an estimate, off by roughly 10–15%. No upstream call. |
| custom, `format=anthropic` | Passthrough to `{base_url}/v1/messages/count_tokens`, same header construction (and same OAuth-specifics omissions) as that provider's `/v1/messages`, and the same one retry without Anthropic-defined tools. Reuses the same account pool / failover loop. |
| custom, `format=openai` | Follows the provider's `count_tokens_mode` (default `estimate`, [providers.md](./providers.md) § Custom endpoints): **`estimate`** runs the same in-process `o200k_base` + image/document estimator as `codex` (so Claude Code `/context` works out of the box with ~10–15% variance on non-OpenAI models, no upstream call); **`url`** forwards to `count_tokens_url`; **`off`** returns the sentinel `{"input_tokens": 0}` (same rationale as `grok`). OpenAI-format CLI providers use `estimate` as well. |

Every locally answered row (codex or opencode-go counted or degraded, grok, custom-openai without URL) still writes a `request_logs` row — `error_code: "count_tokens_stub"` when the answer was the sentinel zero, `NULL` when the local count succeeded ([logging.md](./logging.md)).

### `GET /anthropic/v1/models`

Same live catalog as `GET /openai/v1/models` for the key owner: all providers with usable accounts, including the user's custom providers appended after the builtins. Model groups are not listed (see "Group endpoints"). Envelope is Anthropic-ish `{ data: [{ id, display_name, type: "model" }] }` with `id` = `provider/upstream`.

### Future

Same host keeps `/anthropic/*` for additional Anthropic routes if needed; do not break base URL clients already use.

## Group endpoints (`/g/<slug>/…`)

Every model group ([providers.md](./providers.md) § Model groups) is its own virtual endpoint, in both wire shapes:

| Route | Mirrors |
|-------|---------|
| `POST /g/<slug>/openai/v1/chat/completions` | `POST /openai/v1/chat/completions` |
| `POST /g/<slug>/openai/v1/responses` | `POST /openai/v1/responses` |
| `POST /g/<slug>/openai/v1/audio/transcriptions` | `POST /openai/v1/audio/transcriptions` |
| `GET /g/<slug>/openai/v1/models` | `GET /openai/v1/models` |
| `POST /g/<slug>/anthropic/v1/messages` | `POST /anthropic/v1/messages` |
| `POST /g/<slug>/anthropic/v1/messages/count_tokens` | `POST /anthropic/v1/messages/count_tokens` |
| `GET /g/<slug>/anthropic/v1/models` | `GET /anthropic/v1/models` |

Each group also serves its MCP account's claude.ai connectors at `GET /g/<slug>/mcp` and `POST|DELETE /g/<slug>/mcp/<server_id>` — launch keys only, contract in [mcp-connectors.md](./mcp-connectors.md).

- **Auth is unchanged:** the same project-issued API keys, either header. The slug is resolved **scoped to the key's owner** — another user's slug is a 404, exactly like a cross-user custom slug on the shared base.
- **Unknown slug → `404`** (surface-shaped error envelope): the endpoint does not exist. Unknown `model` on a known slug → `400 invalid_model`, same envelope as the shared base but the message points at the group's configured model names.
- **The group is a closed mapping table:** `model` must exactly match one of the group's model names — including a name that happens to look like `provider/model` only if the group defines that literal string. There is no fallthrough to the shared base's `provider/model` resolution.
- **`GET …/models`** (both shapes) lists exactly that group's model names, `owned_by`/section label `group`, regardless of current target usability.
- Everything after resolution — dispatch, failover, streaming, errors, count_tokens per-provider behavior — follows the expanded target's provider exactly as if the client had sent that `provider/model` on the shared base. Response/stream `model` fields echo the name the client sent — on the native Anthropic passthrough (`claude-code`, custom anthropic-format) too, where the upstream answers under the target's own id: the proxy rewrites `message_start.message.model` on a stream (only that first `data:` line is parsed, held at most 64 KiB; every later byte passes through untouched) and the top-level `model` of a successful non-stream body. A target that answers under another name — a dated snapshot, a server-side fallback — still reads as the group's name to the client; the served id stays in `x-kano-upstream-model` and `request_logs`. The shared base is unchanged: there the answer keeps the upstream's own id. A non-stream response names the expanded target in `x-kano-upstream-provider` / `x-kano-upstream-model` (§ Served upstream headers). `request_logs` stores the expanded canonical id plus `group_name` = `<slug>/<model name>` ([database.md](./database.md)).

## Model routing

**Group endpoints** resolve first by path: the slug names the group (404 when it isn't the caller's), the request's `model` names one of its models (exact match; miss → `400 invalid_model`), and that model's targets expand into the flat candidate list per the group's `strategy` (default `ordered` — full contract in [providers.md](./providers.md) § Model groups and § Routing module). A target pinned to a specific account contributes exactly that account as a candidate; on a bench-type failure the walk continues into the model's later targets within the same request. Steps 4–6 below then apply to the expanded list unchanged.

**Shared bases** (`/openai/v1`, `/anthropic`):

1. A `model` string **without any `/`** is `400 invalid_model` — nothing bare resolves here (group models live on their own endpoints).
2. Otherwise parse `provider` from `model` (`provider/rest` → provider, rest = upstream model id, split on the **first** `/` only — an upstream id may itself contain further `/`).
3. If `provider` is a builtin `ProviderId`, use it directly. Otherwise look it up as a custom provider slug, scoped to the authenticated user (`custom_providers` table) — never resolves another user's slug.
4. Resolve user’s pool for that provider (or custom slug). With the team pool extension the server binary installs, an **unpinned builtin** pool also includes the accounts teammates share with the caller, merged into the caller's own priority order ([providers.md](./providers.md) § Routing module, [teams.md](./teams.md), [extensions.md](./extensions.md) § Pool extension). A user in no team has no shared rows, and with no pool extension the core never looks outside the caller's own rows.
5. Walk the routing module's candidate list ([providers.md](./providers.md) § Routing module) under the pool's `strategy` (default `ordered` = pool priority). Candidates whose stored usage snapshot shows an exhausted window (`utilization ≥ 100`) are skipped up front until that window's `resets_at`. On upstream 401/402/403/429/520/522/524, bench and try the next candidate — 429 benches until the upstream reset when derivable (for `antigravity` that reset is classified out of the response body, see [providers.md](./providers.md) § Antigravity), others 300s (402 = billing/credit exhaustion — e.g. OpenRouter's `402 Insufficient credits` — the account is unusable until topped up, so retrying it per-request just burns a failing upstream round-trip). One provider narrows this: a `403` or `429` that OpenCode Go gives about one model benches nothing, and the last candidate's own answer reaches the client ([providers.md](./providers.md) § OpenCode Go "Refusals").
6. No usable account → error (below).
7. No provider match at all (not a builtin id, not one of the caller's custom slugs) → `400 invalid_model`.

A group-expanded request is indistinguishable from a direct one past resolution: the resolved provider's own rules (reasoning ceiling, prompt cache, betas, loop guard, `count_tokens` support) all follow the **target**, not the group. Client-visible `model` fields echo the group model name the client sent; `request_logs` stores the expanded canonical id plus `group_name` ([database.md](./database.md)).

## Served upstream headers

Every **non-stream** response an upstream answered carries two response headers naming the candidate that produced it — the same pair the row's `request_logs.provider` / `model` store, never the group alias the client addressed:

| Header | Value | Examples |
|--------|-------|----------|
| `x-kano-upstream-provider` | The builtin provider id, or the custom / CLI provider slug | `claude-code`, `antigravity`, `mygw` |
| `x-kano-upstream-model` | The bare upstream model id sent to that provider — the part after the first `/` of the canonical `provider/model` | `claude-opus-5`, `gemini-3-flash` |

They are set on both surfaces — `/openai/v1/chat/completions`, `/openai/v1/responses`, `/openai/v1/audio/transcriptions`, `/anthropic/v1/messages`, `/anthropic/v1/messages/count_tokens` — and on their `/g/<slug>/…` mounts, on success **and** on an upstream error passed through (an upstream `400` still says which target rejected the request). They are absent when no upstream answer is delivered — `400 invalid_model`, `400 no_upstream_account`, `503 upstream_unavailable`, `502` for an adapter call that failed outright, `429 spend_limit_exceeded` and the other pre-dispatch or synthesized failures — and absent on `stream: true` responses, whose headers are committed before the candidate walk runs (§ Eager streaming commit): a streamed response cannot name its target after the fact.

Why: a model group fails over between targets transparently (§ Model routing, [providers.md](./providers.md) § Model groups) and its response bodies echo the group model name, so nothing in the body says which upstream answered. State that only verifies on one upstream — Anthropic `thinking.signature`, Gemini `thoughtSignature` — must not be replayed to another. A client that keys its stored signatures on these headers drops the foreign ones itself, instead of paying a `400` plus a retry on every turn after a switch (measured 2026-09-29: a group that fell back from Claude Code to Antigravity for two turns had every later Claude Code request rejected once, until those turns left the client's context).

## `reasoning_effort`

Client field (OpenAI body; Anthropic may use same via extension or map from omitted):

`none` | `low` | `medium` | `high` | `xhigh` | `max` | omit

| Provider | Mapping | Ceiling |
|----------|---------|---------|
| grok | `/openai/v1`: top-level Chat Completions `reasoning_effort`; omit if unset. `/anthropic`: Responses `reasoning.effort` from `output_config.effort` / `reasoning_effort` / thinking mode (see "Grok reasoning"); **omit `reasoning` entirely** when `thinking.type=disabled` | `xhigh` |
| codex | Omit field if none/unset; else Responses `reasoning: { effort, summary: "auto" }` | `xhigh` |
| claude-code | Map to `output_config.effort`; off/`none` → thinking disabled + safe effort; **no public `thinking: adaptive` API** | `max` |
| antigravity | Gemini `generationConfig.thinkingConfig.thinkingLevel`; `none` → `thinkingBudget: 0` (there is no "none" level). `includeThoughts` is on unless thinking is disabled | `high` |
| opencode-go | `/openai/v1`: forwarded verbatim as top-level `reasoning_effort`, with the post-reject remap below. `/anthropic`: whatever `thinking` and `output_config` the client sends, untouched. Each model has its own list of efforts, so there is no provider-wide ceiling | **none — never clamped** |
| custom, `format=openai` | Forwarded verbatim as top-level `reasoning_effort` (part of the near-passthrough body). **Not** ceiling-clamped. One post-reject remap, below | **none — never clamped** |
| custom, `format=anthropic` | **Dropped** on `/openai/v1` (no `thinking`/`output_config` synthesized); on native `/anthropic`, whatever `thinking` object the client sends goes through untouched — full control, no ceiling | n/a |

**Ceiling clamp — a valid effort above a *builtin* provider's ceiling (`opencode-go` has none) is lowered to that provider's highest supported effort, never rejected.** Example: Claude Code running at `max` with sonnet/haiku remapped to `grok/...` or `codex/...` sends `xhigh` upstream instead of getting a `400`. Ceilings verified 2026-08-02: xAI documents `high` as grok-4.5's top and `xhigh` for grok-4.20-multi-agent, and live grok-4.5 accepts `xhigh` without error (reasoning tokens scale up), so grok's provider-wide ceiling is `xhigh`; codex Responses models (gpt-5.2-codex, gpt-5.1-codex-max) top out at `xhigh` — `max` exists only on non-codex GPT-5.6 models, which this adapter does not serve. **Custom providers are never clamped on the first send** — there is no known upstream ceiling for an arbitrary BYO endpoint, so a custom-openai provider forwards whatever the client sent (already validated against the ladder below) as-is. Builtins are unchanged by the remap below.

**Custom-openai and OpenCode Go unsupported-effort remap (same account, once).** Some BYO OpenAI-compatible servers apply a Jinja chat template that rejects a *valid* ladder token the first send just forwarded. Observed 2026-08-16: Tabby serving Qwen 3.8 27B returns HTTP 400 JSON `{"detail":"TemplateError: Unexpected reasoning effort high. Supported types are xhigh (default), medium, and low."}` — `high` is on our ladder and is legal on official Grok / Codex / Claude, but that template's allowed set is `{xhigh, medium, low}`. Builtin adapters must not remap this: official Grok accepts `high` (and often defaults to it). The recovery lives only in the custom-openai adapter's forwarder, which `opencode-go` shares:

1. First `POST {base}/chat/completions` is still verbatim (model rewrite only).
2. Remap is considered only on **HTTP 400 whose body is not an event-stream**. A 2xx (including a started SSE body) is never read for this purpose and is returned as-is.
3. The 400 text is handed to an ordered list of **effort-rejection parsers** (`providers/custom_openai_reasoning.rs`). The first parser that recognizes the body wins and returns `{rejected, allowed}` (`rejected` / each `allowed` entry is a ladder token). Parsers that do not match return `None`. Unrecognized 400s — including every non-TemplateError — are reconstructed from the already-read text and returned unchanged. Adding another vendor's wording is a new parser on that list, not a change to the first-send or retry policy.
4. First registered parser (2026-08-16): Tabby + Qwen 3.8 Jinja `TemplateError` / `Unexpected reasoning effort <token>. Supported types are …`. Matches anywhere in the body text so FastAPI `{"detail":"…"}` and a bare exception string both work. `(default)` markers in the supported list are ignored.
5. `nearest_reasoning_effort(rejected, allowed)` (in `utils/reasoning.rs`) picks the allowed token closest on `none < low < medium < high < xhigh < max`. **Equal distance prefers the higher token** — so `high` against `{low, medium, xhigh}` is `xhigh` (the client already asked for deeper than `medium`; this template's own default is `xhigh`). If `rejected` is already in `allowed`, or the mapped token equals the `reasoning_effort` we already sent, do not retry.
6. At most **one** retry, same account, same adapter `fetch`, same URL / auth / other body fields: only `reasoning_effort` is rewritten to the mapped token. Not a failover step, not a new acquire, not a group-target switch.
7. If the retry is not 2xx, return that retry response (do not fall back to the original 400). The original 400 body is discarded only after a remap is actually issued.

Does not apply to custom `format=anthropic` (`reasoning_effort` is dropped on `/openai/v1`; native `/anthropic` is passthrough). Does not apply to `grok` / `codex` / `claude-code`.

Only unknown tokens (anything outside the ladder above) → `400` via `parse_reasoning_effort`, for every provider including custom ones — the ladder validation happens before routing to any adapter. Unknown model ids: pass the (clamped, for builtins) effort through when possible.

**Reasoning is effort-only for every provider except `antigravity`**, whose upstream `thinkingConfig` takes a native token budget and therefore does map `thinking.budget_tokens`. Provider handling of the Anthropic `thinking` object:

| Path | `thinking` object |
|------|-------------------|
| `/anthropic` → `claude-code`, `opencode-go` (and custom `format=anthropic`) | Passed through **untouched** |
| `/anthropic` → `grok` | **Honored** for enable/disable + adaptive/enabled mode; effort from `output_config.effort` / `reasoning_effort` (see "Grok reasoning"). `budget_tokens` ignored |
| `/anthropic` → `antigravity` | **Honored**: `type: "disabled"` → `thinkingBudget: 0`; `type: "enabled"` + `budget_tokens` → `thinkingBudget` verbatim — the one provider where `budget_tokens` **is** mapped, because Gemini's `thinkingConfig` takes a token budget natively; otherwise effort → `thinkingLevel` |
| `/anthropic` → `codex` / custom-openai | Dropped — that Chat Completions convert only reads `reasoning_effort` / `output_config.effort` |

Effort inputs, in priority order where applicable: (1) `reasoning_effort` (OpenAI field, also accepted on an Anthropic body); (2) `output_config.effort` on the Anthropic surface. Invalid values still `400` via `parse_reasoning_effort`.

## Prompt cache

| Path | Policy |
|------|--------|
| `/anthropic` → `claude-code` | **Strict passthrough** of all client `cache_control`. Do not reorder tools/system/messages or normalize away cache-relevant structure. Fixed system prepend is byte-stable when added. |
| `/openai/v1` → `claude-code` (Chat Completions, and the `/openai/v1/responses` conversion path) | **Proxy-placed breakpoints.** The OpenAI wire has no `cache_control`, so the converted body gets up to **four** `ephemeral` markers — Anthropic's per-request maximum — placed the way an agent loop wants them: (1) the **last tool definition** and (2) the **last `system` block** (the fixed Claude Code prepend is already in place when the marker is added), both `ttl: "1h"` — tools render before system, so these two entries cover the static prefix and should survive a human pause; (3) the **last cacheable block of the previous `user` turn** and (4) the **last cacheable block of the last message** (walking back past `thinking` / `redacted_thinking`; `text`, `image`, `document`, `tool_use`, `tool_result` qualify) — the standard multi-turn placement, each turn's breakpoint being the next turn's read point, with the previous turn kept as a fallback read point for a turn that appended more than the 20-position lookback or was edited. Message markers use `ttl: "1h"` when the client sent `prompt_cache_key` — an explicit declaration that the request belongs to a multi-request conversation; the Codex CLI sends its thread id there on every request — and the default 5 minutes otherwise, so a one-shot API caller pays the 1.25× write only on its own unique tail. Longer-TTL entries always precede shorter ones, as Anthropic requires. Explicit block markers only: never the top-level automatic field. Why: measured 2026-09-04, a Codex CLI → `claude-fable-5-1` session on `/openai/v1/responses` sent ~1.5M uncached input tokens in eight minutes with `cache_creation_input_tokens = 0` on every row, then benched the account. |
| `/anthropic` → `grok` | Strip `cache_control` on convert; no Anthropic-style breakpoints upstream. Sticky ids only from client `x-grok-*` headers — never derived. |
| `/anthropic` → `codex` | Strip `cache_control` on convert. Client `metadata.user_id` (non-empty string ≤ 256 chars) → Responses `prompt_cache_key` + stable `session_id` header, **both fitted to OpenAI's 64-char limit** (over-long on either one is a hard `400`), keeping a session's turns on one upstream cache shard (see "Codex request/response shape"). A client-supplied id translated between wire formats — never invented server-side. |
| `/openai/v1` or `/anthropic` → `grok` | Forward client `x-grok-conv-id` (and session/turn) when supplied; **never invent**. Prefix cache works without conv-id (see [providers.md](./providers.md)). |
| `/anthropic` → `opencode-go` | **Strict passthrough** of all client `cache_control`, like a custom `format=anthropic` endpoint. |
| `/openai/v1` or `/anthropic` → `opencode-go` | A stable `x-opencode-session` on every request, which OpenCode uses for cache routing: the client's own session id where it sends one, else derived from the conversation's opening ([providers.md](./providers.md) § OpenCode Go "Conversation id"). |
| `/anthropic` → custom, `format=anthropic` | **Strict passthrough** of all client `cache_control`, same as `claude-code` (no system prepend to keep byte-stable, though — there isn't one). |
| `/openai/v1` → custom, `format=anthropic` | Same four proxy-placed breakpoints and TTL rule as `claude-code` above (no system prepend, so the system marker lands on the client's own last system block; a request without tools or system gets only the message markers). |
| `/anthropic` → custom, `format=openai` | Strip `cache_control` on convert, same as `grok`/`codex`. |

**Keep prompt cache for 1 hour** (an account switch, [providers.md](./providers.md) § Request edits) changes the lifetime on the `claude-code` and custom `format=anthropic` rows above and nothing else: with it on, the client's own markers on `/anthropic` are sent with `ttl: "1h"`, and on `/openai/v1` the proxy-placed message markers are `1h` whether or not the client sent `prompt_cache_key`. Strict passthrough otherwise still holds: no marker is added, moved or removed.

## Streaming

Every streaming response, both surfaces, every provider, is relayed byte-for-byte from upstream — this proxy never buffers a whole completion before forwarding it — through a shared keepalive / eager-commit wrapper (`proxy/sse.rs`). The exceptions are the usage chunk on `/openai/v1/chat/completions`, which gains `usage.cost` (that path forwards whole lines, holding at most one partial line; § Cost in usage), and the `message_start` line of a group endpoint's native Anthropic passthrough, whose `model` becomes the group's name (§ Group endpoints). Both wrappers are **demand-driven**: while the client is not consuming, the pump stops reading upstream (backpressure propagates instead of the remainder buffering in memory), and the keepalive/idle timers pause with it — a client-side stall is not an upstream silence gap, so it neither draws keepalives into an unread queue nor counts toward the 120s upstream idle timeout.

### `message_start` and the client's context indicator

On the `/anthropic` surface, Anthropic clients read the **context size** off `message_start.usage.input_tokens` — Claude Code's `ctx` indicator is that field. The three conversion paths cannot always fill it, and what they do about that differs:

| Path | `message_start.input_tokens` |
|---|---|
| `claude-code`, `opencode-go` (native passthrough) | Upstream's own, untouched |
| **Gemini → Anthropic** (`antigravity`) | **Real.** The event is withheld until an upstream frame reports `promptTokenCount`, which Gemini carries on the same frame as the first content part (measured against CloudCode, 2026-08-22). If content is ready and no frame ever reported a count, the turn ends as an `error` event — a wrong context size is worse than a visible failure, and there is no honest number to substitute. An upstream that streams nothing at all therefore emits `error` with no preceding `message_start`. |
| OpenAI → Anthropic (`codex`, `grok`, custom) | **Real when the upstream reports usage before its first content chunk; `0` otherwise.** Usage is harvested from *every* chunk/event carrying it, not just the terminal one, and `message_start` is emitted lazily (first content block), so an early report lands in it. Measured against codex (`gpt-5.4-mini`, 2026-08-22) the Responses stream reports usage only on completion, so `0` is what those clients get; the same is expected of grok. Some OpenAI-compatible custom endpoints do emit usage on every chunk under `stream_options.include_usage`, and those now work. Neither codex nor grok exposes a `countTokens` method, so there is no second source to consult, and the stream is never buffered to wait for the final usage chunk. Do not invent a number here. |

Usage from later frames is merged **field-wise**, not replaced: Gemini repeats `promptTokenCount` on trailing frames without repeating `candidatesTokenCount`, so replacing the object wholesale zeroes the output count (every Antigravity request would log `completion_tokens: 0`). `input_tokens` and `cache_read_input_tokens` move as a **pair** — taking a later frame's prompt count while keeping an earlier frame's cache number would count the cached tokens twice.

### Eager streaming commit

When the client requests `stream: true` (OpenAI body field, or Anthropic Messages body field — `count_tokens` never streams), the proxy **commits the HTTP response immediately**:

1. Returns `200` + `Content-Type: text/event-stream` **before** account acquire, token refresh, failover, or the upstream call.
2. Starts **keepalive comments from second 0** (not from first upstream byte).
3. Runs the pool/failover loop and upstream fetch **inside** the stream. Upstream TTFB of tens of seconds (large context prefill / long reasoning) no longer counts against the client's response-headers timeout — the client already has headers and is only waiting for tokens.
4. A client disconnect mid-wait cancels the stream and its row is logged as `client_abort`, so a request torn down while still awaiting upstream headers never vanishes without a row.

**Non-stream** requests (`stream` absent/false) are unchanged: the proxy still waits for upstream headers and returns that HTTP status. The two surfaces deliver a non-stream upstream response differently, and deliberately so: `/anthropic` returns it **as received** — status, body, and every upstream header (rate-limit headers included), with only a clone peeked for usage — while `/openai/v1` Chat Completions rebuilds it with the upstream status, body, and `content-type` alone (audio transcriptions pass headers through). The one exception is an account borrowed through the pool extension ([extensions.md](./extensions.md) § Pool extension): rate-limit, `retry-after` and org/account-identity headers state the **owner's** quota, so they are dropped from every delivery path for those rows (the streamed passthrough's `anthropic-ratelimit-*` re-emission included). Own accounts are unaffected. When a non-stream request nevertheless gets an event-stream body back (an upstream that ignores `stream: false`), it is wrapped with keepalive/idle-timeout handling and passed through with the upstream status ("legacy attach", [logging.md](./logging.md)).

### Keepalive and idle timeout

- **Keepalive comments** (`: keepalive\n\n`, an SSE comment line clients ignore) fire every 10s of silence, so no intermediary mistakes a thinking model for a dead connection. Keepalives re-arm after **every** real upstream chunk, so any silence gap anywhere in the stream gets them (including the pre-upstream TTFB window under eager commit). It stays well under 30s because clients with shorter idle timeouts (e.g. Claude Code) read a 30s silence gap as a dropped connection and retry, even though the upstream is still working.
- **120s upstream idle timeout.** Applies only **while an upstream body is being piped** — not during the acquire/refresh/TTFB wait before the first upstream byte. If no real upstream chunk (keepalive comments do not count) arrives for 120s after piping starts, the proxy emits one final stall frame, then ends the stream cleanly. Frame shape is surface-specific:
  - Anthropic surface: `event: error\ndata: {"type":"error","error":{"type":"overloaded_error","message":"upstream stalled: no data received for 120s"}}\n\n`
  - OpenAI surface: `data: {"error":{"message":"upstream stalled: no data received for 120s","type":"api_error","code":"upstream_stall"}}\n\n`

  Logged as `error_code: "upstream_stall"` unconditionally on an idle-timeout close — see [logging.md](./logging.md) for the full close-reason → `error_code` mapping.

  **A converting stream passes every upstream frame on, even one with nothing to say.** The timer sees the adapter's output, so a Gemini converter (Antigravity, both surfaces) that emitted nothing for a frame without content would make Google's heartbeat read as silence. Measured 2026-11-21 on `gemini-4-neon-high` asked to write a large file with Claude Code's Write tool: thought frames every ~2–4s until 13s, then two empty frames (no parts, no usage) at 73s and 133s while the call was generated, then the whole `functionCall` in one frame at 159s. The proxy closed that stream at 133s as `upstream_stall` with nothing sent. Production showed the same shape: three ~130s `upstream_stall` rows with zero output on one 134k-token prompt, then a 172s success with 24841 output tokens. A Gemini frame that converts to nothing therefore yields the SSE comment `: upstream-heartbeat\n\n`, which clients ignore like a keepalive but which, unlike the proxy's own keepalive, is a real upstream chunk and re-arms the timer. The Grok `/anthropic` converter does the same for a `data:` line it holds back behind an open reasoning item (the `output_text` / `function_call` events — see "Thinking + tool_use ordering"), so a long tool call generated before the reasoning closes is not read as silence; it sends that heartbeat only after `message_start`, so a turn that fails before any real frame still gets its error frame and counts as having produced no output.
- **First-byte (headers) timeout.** Each upstream attempt's fetch — the wait for upstream **response headers** — is bounded by `UPSTREAM_FIRST_BYTE_TIMEOUT_MS` (env var, default **180000**; applies per attempt, both surfaces, stream and non-stream). Without it the server would sit through the upstream edge's own ~100–125s `524` (observed 2026-08-13, five 125s hangs) and, when even that edge gave up silently, wait until the client's own timeout. On trip: abort the fetch, exclude that candidate **for this request only** (no bench — see [providers.md](./providers.md) § Routing module "Penalties"), and try the next candidate; none left → the normal synthesized `upstream_unavailable`. **Do not set it below ~150s**: legitimate TTFB on large-context prefill has been observed at 95–122s — the default is a backstop against black-holed connections, not a latency target.

### In-stream errors (stream: true)

Because HTTP status/headers are already `200` when streaming starts, failures discovered after commit cannot change the status line. They surface as a **single terminal SSE error frame**, then the stream ends — same pattern as codex mid-turn failures and the stall frame above.

**Every post-commit failure must end as a structured frame — never a raw stream abort.** Claude Code classifies an in-stream failure by the error event's shape and wording to decide whether to auto-retry (its gateway protocol; a pre-output failure with a well-formed transient error is retried, a malformed one is unpredictable). So internal exceptions on the dispatch path — a bench-write failure, an adapter throw, a fetch rejection before piping — are caught and translated to the matching frame below (`api_error` type when nothing more specific applies), never surfaced as a raw stream abort. An upstream body that fails before its first byte likewise ends with the generic `upstream_error` frame. A bare end is reserved for the one case with no channel left: the body failed after real upstream bytes flowed, possibly mid-frame.

| Failure | OpenAI frame (approx) | Anthropic frame (approx) | `error_code` |
|---------|----------------------|--------------------------|--------------|
| No account bound | `data: {"error":{"message","type":"invalid_request_error","code":"no_upstream_account"}}` | `event: error` + `invalid_request_error` message | `no_upstream_account` |
| All accounts benched / loop exhausted | `…code":"upstream_unavailable"}` | `event: error` + `api_error` / `upstream_unavailable` | `upstream_unavailable` |
| Upstream non-2xx after failover (non-bench) | OpenAI-shaped `error` from upstream body when JSON, else generic `upstream_error` | Anthropic `event: error` with mapped type/message | `upstream_error` |
| Adapter call failed outright (network, adapter error) | `data: {"error":{"message":"upstream error","type":"api_error","code":"upstream_error"}}` | `event: error` + `api_error` / `upstream error` | `upstream_error` |
| Upstream body failed before its first byte | same generic `upstream_error` frame | same `api_error` frame | `incomplete_stream` |
| Idle timeout (above) | stall frame | stall frame | `upstream_stall` |

Non-stream requests still return the table in **Errors** as real HTTP status codes (`400` / `503` / pass-through upstream status). Clients that need HTTP-level errors for account/pool failures should use non-stream, or treat in-stream `error` events as terminal.

## Degenerate tool-call loop guard

A converted agent (`grok`, `codex`, `antigravity`, or a custom `format=openai` provider; never native `claude-code`/`opencode-go`/custom `format=anthropic` passthrough) can get stuck calling the identical tool with identical arguments indefinitely, burning usage with no upstream error to signal it. Before dispatching a conversion-path request — on **both** surfaces — this proxy walks the trailing message history for a run of identical tool-call/tool-result rounds. Exempt adapters are native Anthropic passthrough only (`claude-code` / `opencode-go` / custom `format=anthropic`), decided from the highest-priority resolved target. `grok` and `antigravity` expose `messages()` for their `/anthropic` conversions but are **not** exempt (still conversion paths). `/openai/v1/responses` runs the guard on the converted Chat history before choosing its native or conversion path, so there it applies to every target:

- **Anthropic shape** (`/anthropic/v1/messages` body, before conversion): a *unit* is an assistant message whose content contains exactly one `tool_use` block (accompanying text blocks are ignored for identity), immediately followed by a user message carrying a `tool_result` for it. Identity = tool name + the serialized `input` (absent or `null` reads as `{}`); `tool_result` contents are irrelevant to identity.
- **OpenAI shape** (`/openai/v1/chat/completions` body): a unit is an assistant message with exactly one `tool_calls` entry, immediately followed by a `role: "tool"` result. Identity = `function.name` + the raw `function.arguments` string.
- A trailing run of **8 or more** identical, consecutive units trips the guard (7 does not). An assistant message with two-or-more tool calls in the same turn, a differing identity partway back, or a plain trailing turn (no tool round at the very tail) all stop the run from extending further.

On trip: `400`, no upstream call, logged with `error_code: "loop_detected"` (authenticated only — see [logging.md](./logging.md)):

- Anthropic: `{"type":"error","error":{"type":"invalid_request_error","message":"degenerate tool-call loop detected: <name> repeated <n> times with identical input; aborting so the client can recover"}}`
- OpenAI: `{"error":{"message":"degenerate tool-call loop detected: <name> repeated <n> times with identical input; aborting so the client can recover","type":"invalid_request_error","code":"loop_detected"}}`

`claude-code` and custom `format=anthropic` are exempt on `/openai/v1/chat/completions` and `/anthropic/v1/messages` (and their group mounts) — both speak Anthropic Messages natively, so on `/anthropic` this proxy never reshapes their tool-call history to begin with.

## Errors

JSON error objects; OpenAI-ish or Anthropic-ish envelope depending on surface.

The session management routes (`/api/*`) answer a plain `{"error": "<message>"}` instead ([auth.md](./auth.md)). The team and App connect routes the server binary adds use the same body and also send `Cache-Control: no-store` ([teams.md](./teams.md) § HTTP, [app-connect.md](./app-connect.md) § Flow).

| Situation | HTTP (non-stream) | HTTP (`stream: true`) | `code` (approx) |
|-----------|-------------------|----------------------|-----------------|
| Missing/invalid API key | 401 | 401 (pre-dispatch; never reaches eager commit) | `invalid_api_key` |
| Model string invalid | 400 | 400 (pre-dispatch) | `invalid_model` |
| Unknown group slug (`/g/<slug>/…` that isn't the caller's) | 404 | 404 (pre-dispatch) | `not_found` (Anthropic: `not_found_error` type; on `/responses` and in the log row: `group_not_found`) |
| No account **bound** for provider | 400 | **200** + in-stream error frame | `no_upstream_account` |
| All bound accounts benched / unavailable | 503 (+ `Retry-After` when known) | **200** + in-stream error frame (`Retry-After` is not re-applied on the already-sent SSE response) | `upstream_unavailable` |
| Upstream non-2xx, non-bench status (outside 401/402/403/429/520/522/524) | pass through status when possible | **200** + in-stream error frame | `upstream_error` |
| Adapter call failed outright (network, adapter error) | 502 | **200** + in-stream error frame | `upstream_error` |
| Reasoning rejected | 400 | 400 (pre-dispatch / adapter before stream body) | `invalid_reasoning` |
| Degenerate tool-call loop (conversion path only — see above) | 400 | 400 (pre-dispatch) | `loop_detected` |
| Responses request needing server-side state or an unconvertible part (`previous_response_id`, `conversation`, `background`, `item_reference`, `input_file`, `input_audio`, an `input_image` without `image_url` — see `POST /openai/v1/responses`) | 400 | 400 (pre-dispatch) | `unsupported_field` |
| Audio part sent to a provider with no audio wire, or an unrecognized audio `format` (see "Audio input") | 400 | 400 (pre-dispatch) | `unsupported_modality` / `unsupported_audio_format` |
| Request body over the proxy's 512 MiB ingress limit (see below) | 413 (plain text, before dispatch) | 413 (before dispatch) | — |
| Key's spend limit reached ([pricing.md](./pricing.md)) | 429 | 429 (pre-dispatch) | `spend_limit_exceeded` (Anthropic surface: `rate_limit_error` type) |
| Upstream idle / client abort mid-stream | n/a (stream only) | 200 + stall frame or clean cancel | `upstream_stall` / `client_abort` |

Auth failures (missing/invalid API key) are envelope-shaped per **surface**, matched on request path prefix rather than on provider: `/anthropic/*` and a group's `/g/<slug>/anthropic/*` get the Anthropic shape `{"type":"error","error":{"type":"authentication_error","message":"Missing API key"|"Invalid API key"}}`; every other path (including `/openai/*`) keeps the OpenAI shape shown in the table above.

`400 no_upstream_account` (non-stream) / in-stream `no_upstream_account` is reserved for the *unbound* case: the user has **zero** accounts for the resolved provider, so retrying can never help. When accounts exist but none is usable *right now* (every one benched — e.g. the pool's single account just got benched for its cooldown), non-stream returns `503 upstream_unavailable` with `Retry-After` set to the seconds until the earliest bench expiry (min 1, **capped at 60**) when known — a transient error agent clients retry instead of treating as fatal. The cap exists because well-behaved clients may honor `Retry-After` without an upper bound (the Anthropic SDK sleeps for whatever the header says): when the earliest recovery is a weekly usage reset days out, telling the client "come back in 3 days" turns one exhausted account into a client-side outage — a retry against a 503 costs microseconds, so err on retrying too soon. On `stream: true` the same condition is an in-stream error (HTTP already `200`). If the failover loop itself exhausts the candidate list mid-request (every candidate it reached failed with a bench-type status), the result is the **same synthesized `503 upstream_unavailable` + `Retry-After`**, recomputed from the just-updated bench/limit facts across the tried candidates — never the last upstream response passed through verbatim. Passing it through would hand the client one account's raw `429` whose `Retry-After` can point at that account's weekly reset days out — a gateway-aware client honoring that header then benches this whole proxy for one account's reset (measured 2026-08-14: a downstream failover client cooled the proxy off for 2.3 days over exactly this) — or, for codex, an HTML edge-challenge wall. Stream mode emits the same condition as the in-stream `upstream_unavailable` frame. Non-bench upstream errors are never synthesized: the first non-bench response returns/pipes through immediately (`upstream_error`).

**Request body limit.** The LLM surfaces (`/openai/v1`, `/anthropic`, `/g`) accept request bodies up to **512 MiB**. A larger body is answered `413` when the route reads it — after the API-key check, before any parsing or dispatch, with no `request_logs` row. The body is buffered and parsed whole, so the limit bounds per-request memory; it sits above OpenAI's 50 MB request payload ceiling for image inputs, so the proxy never refuses a body its upstreams would take. The HTTP framework's own 2 MiB extractor default would refuse a Codex turn carrying pasted logs or screenshots, which is routine. An upstream's own `413` is a different failure: it passes through like any other non-bench status (an in-stream `upstream_error` frame when streaming).

**`x-should-retry` marker.** Claude Code's gateway protocol reads this response header to override its retry classification. The proxy sets `x-should-retry: false` on failures where a retry can never help — `400 no_upstream_account`, `400 invalid_model`, `404` for an unknown group slug, `400 loop_detected`, `400 unsupported_modality`, `400 unsupported_audio_format`, `400 unsupported_field`, a transcription request without `file`, `429 spend_limit_exceeded` — so the client doesn't burn its ~10-attempt retry budget on them, and `x-should-retry: true` on the synthesized `503 upstream_unavailable` (transient by construction). Other statuses carry no marker and keep the client's default classification. A streaming response has already committed HTTP 200 and cannot add this header.

**Upstream identity on errors.** An error passed through from an upstream keeps the `x-kano-upstream-provider` / `x-kano-upstream-model` headers of the target that produced it (§ Served upstream headers); synthesized errors — everything in the table above except the pass-through row — carry neither.

Authenticated pre-dispatch refusals that carry an `error_code` in [logging.md](./logging.md) § Error codes (invalid model, unknown group, no upstream account, loop-guard trip, unsupported field/modality/audio format, spend limit) are each logged as one `request_logs` row, written off the request path, same as a real dispatch. Invalid JSON and an invalid reasoning effort are answered without a row, and unauthenticated 401s are never logged — see [logging.md](./logging.md) § Pre-dispatch logging policy.

## Rate limits

No platform per-request rate limit. Upstream rate limits apply; the pool benches on 401/402/403/429 (300s, or for 429 until the upstream reset when derivable) and briefly (30s) on upstream edge-timeout statuses 520/522/524; a `529` is never benched but gets one same-account retry before any bytes are piped, and a repeat `529` moves on to the next candidate when there is one; an account whose usage snapshot shows an exhausted window is skipped until that window resets ([providers.md](./providers.md) § Routing module). A key with a configured **spend limit** gets 429 `spend_limit_exceeded` once its window's estimated spend reaches the ceiling — see [pricing.md](./pricing.md). The check is pre-dispatch and never counts a 429'd request itself as spend.

## Changelog (admin)

### `GET /api/changelog`

Session-auth JSON for the admin UI: the running server version, the newest published release, an update flag, and the sanitized release list — sourced from the GitHub Releases of the configured `GITHUB_REPO`, cached in process. `?refresh=true` bypasses the freshness window. Full contract (response shape, caching, stale-serve, sanitization) in [changelog.md](./changelog.md).
