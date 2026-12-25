export type ProviderId = "claude-code" | "codex" | "grok" | "antigravity" | "opencode-go"

/**
 * Where a request goes right now, not which row is first: `limited` is a
 * usage window at 100% waiting on its reset (docs/admin-ui.md § Providers
 * page). The `Primary` badge reads priority order instead.
 * `active_no_fable` / `active_fable` exist only on Claude Code pools: the
 * first usable account when its seat cannot serve Fable, and the first
 * usable Fable-eligible account below it — where Fable traffic goes.
 * `reauth` is an expired sign-in (usage probe 401, an upstream 401, or an
 * access token that ran out and could not be refreshed): it stays until a
 * request or a refresh succeeds or the operator signs in again, and any
 * windows it still carries are the last known values.
 */
export type AccountStatus =
  | "active"
  | "active_no_fable"
  | "active_fable"
  | "standby"
  | "limited"
  | "benched"
  | "reauth"

export type User = {
  id: string
  email: string
  name: string | null
  picture_url: string | null
}

/** The usage notice as `GET /api/auth/me` reports it (docs/auth.md § Usage notice). */
export type UsageNotice = {
  /** What `POST /api/auth/notice` must send back: the version this text belongs to. */
  version: string
  /** `YYYY-MM-DD`, the date the page prints. */
  updated: string
  accepted: boolean
}

export type UsageWindow = {
  label: string
  utilization: number | null
  resets_at: string | null
  /** Replaces the percent caption when set — a pool extension's own "used / ceiling" reading. */
  value?: string | null
  /** The window's length, only where it is known (docs/providers.md § Usage cache "Window fields"). */
  window_seconds?: number | null
  /** The quota scope this window meters; absent when it gates the whole account (docs/providers.md § Routing module "Quota scopes"). */
  scope?: string | null
}

export type ProviderAccount = {
  id: string
  status: AccountStatus
  /** Display name — already the custom one when the user set it. */
  label: string | null
  /** The user's own name for this account; null = falls back to upstream identity. */
  custom_label: string | null
  account: Record<string, unknown> | null
  /**
   * `credits` appears only on a shared Codex row, where the pool extension hands the
   * owner's stored balance along with the account's windows; an own row's
   * credits ride in `account`.
   */
  usage: { windows: UsageWindow[]; credits?: CodexCredits | null } | null
  error: string | null
  /**
   * Present only on a row the viewer borrows from a teammate, through the team
   * pool extension (docs/admin-ui.md § Providers page). Such
   * a row has no usage surface of the core's own — `error` and `account` are
   * null, and `usage` is whatever the pool extension hands the borrower — and only
   * Move up / Move down may be pressed on it; Rename, Resume and Remove are the
   * owner's alone and answer 403.
   */
  share?: { teamId: string; teamName: string; ownerLabel: string }
  /**
   * The owner opted this row into routing on paid credits once its plan limits
   * are used up (docs/admin-ui.md § Providers page). Codex only; always false
   * on a shared row.
   */
  allow_credits: boolean
  /**
   * Routable only because of credits: a plan window is exhausted and credits
   * are allowed and available. The status is then active/standby, not limited.
   * On a shared row, only where the pool extension handed its credits.
   */
  on_credits: boolean
  /**
   * The account's request-edit switches (docs/providers.md § Request edits).
   * On a shared row they are the owner's, shown as tags only.
   */
  strip_fast_mode: boolean
  strip_claude_code_line: boolean
  force_cache_ttl_1h: boolean
  /**
   * A bench is running on the row right now, whatever `status` says: an expired
   * sign-in reads `reauth` with or without one, and Resume is offered only while
   * there is a bench to clear.
   */
  benched: boolean
  /**
   * When requests through an own row stop unless the operator signs in again
   * (docs/providers.md § Sign-in state): the end the provider stated for the
   * sign-in, once it is a week or less away, or the access token's expiry while
   * the refresh token has been refused. Null otherwise.
   */
  sign_in_expires_at: string | null
}

/**
 * Codex's credit balance as upstream reports it, under `account.credits`.
 * `balance` is the raw upstream string (a number as text).
 */
export type CodexCredits = {
  has_credits: boolean
  unlimited: boolean
  balance: string | null
}

/**
 * How a pool or a group orders the candidates a request may run on
 * (docs/providers.md § Routing module). `ordered` — priority order, first
 * usable candidate — is the only value today, so the UI offers no choice and
 * sends the stored value back unchanged.
 */
export type RoutingStrategy = "ordered"

/** What the server falls back to, and what a new group sends. */
export const DEFAULT_ROUTING_STRATEGY: RoutingStrategy = "ordered"

export type AccountsResponse = {
  accounts: ProviderAccount[]
  /** The pool's routing strategy. */
  strategy: RoutingStrategy
}

/** Arbitrary JSON object merged into outgoing generation bodies (docs/providers.md § Request edits). */
export type RequestBodyFields = Record<string, unknown>

/**
 * One account's request edits as
 * `PATCH /api/providers/:provider/accounts/:id` stores and returns them
 * (docs/auth.md). Builtin accounts carry only the switches; custom endpoints
 * and CLI providers also carry `request_body`.
 */
export type RequestEdits = {
  strip_fast_mode: boolean
  strip_claude_code_line: boolean
  force_cache_ttl_1h: boolean
  request_body: RequestBodyFields | null
}

/**
 * What the Edit account dialog writes to one builtin account and the server
 * stores (docs/auth.md): the display name, Codex's credit opt-in and the
 * request-edit switches.
 */
export type AccountSettings = {
  custom_label: string | null
  allow_credits: boolean
  strip_fast_mode: boolean
  strip_claude_code_line: boolean
  force_cache_ttl_1h: boolean
}

/** Reset window for a key's spend limit (docs/pricing.md). */
export type SpendLimitInterval = "daily" | "weekly" | "monthly" | "total"

export const SPEND_LIMIT_INTERVALS: SpendLimitInterval[] = [
  "daily",
  "weekly",
  "monthly",
  "total",
]

export type ApiKey = {
  id: string
  name: string
  key_prefix: string
  last_used_at: string | null
  /** USD ceiling per window; null = unlimited. */
  spend_limit: number | null
  spend_limit_interval: SpendLimitInterval
  /** Whether subscription (OAuth) traffic counts toward the limit. */
  spend_limit_include_oauth: boolean
  /** Estimated USD spent in the current window — GET /api/keys only; null when unreadable. */
  window_spend?: number | null
  /**
   * The CLI device that minted the key (docs/cli.md § Keys and groups), by its
   * current name — GET /api/keys only, resolved at read time; null for a key
   * created here.
   */
  device_name?: string | null
}

/**
 * One launch key's calls to one claude.ai connector (docs/mcp-connectors.md
 * § What is recorded). Names are as they were at first use; no ids.
 */
export type ConnectorUse = {
  server_id: string
  server_name: string | null
  api_key_name: string
  /** The key still exists: a session running now, or a launch that died. */
  key_live: boolean
  device_name: string | null
  account_label: string | null
  calls: number
  failures: number
  first_used_at: string
  last_used_at: string
}

export type CreatedKey = ApiKey & {
  key: string
}

/**
 * Two disjoint shapes behind one response: `authorization_url` for the browser
 * redirect flow (Claude Code), the device-code fields for the poll flows
 * (Codex, Grok, OpenCode Go).
 */
export type LoginStart = {
  login_id: string
  authorization_url?: string
  user_code?: string
  verification_uri?: string
  verification_uri_complete?: string
  interval?: number
}

/**
 * The builtin provider pools, in display order — the single source of truth
 * for Providers, Models, and the login brand panel.
 *
 * Names and descriptions are **not** here: they are user-facing copy and live
 * in the message catalog under `provider.<id>.name` / `provider.<id>.blurb`
 * (see docs/i18n.md). This list carries only the wire ids and their order.
 */
export const PROVIDERS: { id: ProviderId }[] = [
  { id: "claude-code" },
  { id: "codex" },
  { id: "grok" },
  { id: "antigravity" },
  { id: "opencode-go" },
]

export const PROVIDER_IDS: ProviderId[] = PROVIDERS.map((p) => p.id)

export type CatalogModel = {
  id: string
  /** Builtin `ProviderId`, or a custom provider's slug. */
  provider: string
  display_name: string
}

export type ModelsResponse = {
  data: CatalogModel[]
  providers: Array<{
    provider: string
    error: string | null
  }>
}

/** Wire format a custom endpoint speaks. Immutable after creation. */
export type CustomProviderFormat = "openai" | "anthropic"

export type CustomProviderModelsMode = "auto" | "manual"

/** How `POST /anthropic/v1/messages/count_tokens` is answered for an `openai`-format custom endpoint. */
export type CustomProviderCountTokensMode = "estimate" | "url" | "off"

/** Only two states surfaced for custom cards — no standby/unusable nuance. */
type CustomProviderStatus = "active" | "benched"

/** One machine signed in with `kano-proxy login` (docs/cli.md). */
export type CliDevice = {
  id: string
  name: string
  last_seen_at: string | null
  created_at: string
  /** API keys the device minted that still exist — revoked with the device. */
  key_count: number
}

/** One local endpoint registered by `kano-proxy add` (docs/cli.md). */
export type CliProvider = {
  id: string
  slug: string
  name: string
  format: CustomProviderFormat
  /** Live tunnel state, read from the server's tunnel registry at request time. */
  connected: boolean
  /** The internal pool-state row — what a model-group target pins to (docs/admin-ui.md § Groups page). */
  account_id: string | null
  /** The exposed model ids — the agent report with the whitelist applied. */
  models: string[]
  models_updated_at: string | null
  device_name: string | null
  /** The request edits on its account row; off / null when it has none (`account_id` null). */
  strip_fast_mode: boolean
  strip_claude_code_line: boolean
  force_cache_ttl_1h: boolean
  request_body: RequestBodyFields | null
}

/**
 * A CLI provider a teammate shares with the viewer (the team pool extension;
 * docs/extensions.md § Pool extension "Shared CLI providers"). Read-only:
 * every write is the owner's, and the owner's device name and custom request
 * fields never reach the viewer.
 */
export type SharedCliProvider = {
  id: string
  slug: string
  name: string
  format: CustomProviderFormat
  connected: boolean
  account_id: string
  models: string[]
  models_updated_at: string | null
  share: { teamId: string; teamName: string; ownerLabel: string }
  /** Whatever bars the pool extension hands this viewer; null when it hands none. */
  usage: { windows: UsageWindow[] } | null
  /** The viewer owns a provider with this slug, so requests to it go to their own. */
  shadowed: boolean
  /** The owner's request edits, shown as tags only. */
  strip_fast_mode: boolean
  strip_claude_code_line: boolean
  force_cache_ttl_1h: boolean
  has_request_body: boolean
}

/** `GET /api/cli/providers` — the viewer's own CLI providers, then the ones shared with them. */
export type CliProvidersResponse = {
  providers: CliProvider[]
  shared: SharedCliProvider[]
}

/** A pending `kano-proxy login` login, as the authorize view reads it. */
export type CliLoginRequest = {
  device_name: string
  approved: boolean
}

/** User-defined BYO OpenAI-/Anthropic-compatible upstream. `GET /api/custom-providers` item shape. */
export type CustomProvider = {
  id: string
  slug: string
  name: string
  format: CustomProviderFormat
  base_url: string
  /**
   * How `POST /anthropic/v1/messages/count_tokens` is answered for `openai`-format
   * rows (docs/providers.md § Custom endpoints): `estimate` (default, in-process
   * `o200k_base` + image/document estimates), `url` (POST verbatim to
   * `count_tokens_url`), or `off` (sentinel `{"input_tokens": 0}`).
   */
  count_tokens_mode: CustomProviderCountTokensMode
  /**
   * Complete URL of an Anthropic-shaped `/v1/messages/count_tokens` to post to
   * verbatim — nothing is appended, unlike `base_url` (docs/providers.md
   * § Custom endpoints). Set only when `format === "openai"` and
   * `count_tokens_mode === "url"`. Not a secret, so it is returned on read and
   * pre-filled on edit.
   */
  count_tokens_url: string | null
  models_mode: CustomProviderModelsMode
  manual_models: string[]
  /** Non-secret display mask, e.g. "sk-abc…f3a2". Never the plaintext key. */
  key_mask: string | null
  /**
   * The `upstream_accounts` row holding this endpoint's key — what a model
   * group target pins to (docs/admin-ui.md § Groups page). `null` when the
   * account row is missing, which is the one case the picker cannot offer.
   */
  account_id: string | null
  status: CustomProviderStatus
  /** The request edits on its account row; off / null when it has none (`account_id` null). */
  strip_fast_mode: boolean
  strip_claude_code_line: boolean
  force_cache_ttl_1h: boolean
  request_body: RequestBodyFields | null
}

/**
 * A custom endpoint a teammate shares with the viewer, through the team pool
 * extension (docs/admin-ui.md § Providers page "Shared
 * endpoints"). Read-only: nothing here locates or unlocks the endpoint — no
 * base URL, token-count URL, key mask or manual models — and every write route
 * answers 404 for its id.
 */
export type SharedCustomProvider = {
  id: string
  slug: string
  name: string
  format: CustomProviderFormat
  status: CustomProviderStatus
  account_id: string
  share: { teamId: string; teamName: string; ownerLabel: string }
  /** Whatever bars the pool extension hands this viewer; null when it hands none. */
  usage: { windows: UsageWindow[] } | null
  /** The viewer owns a provider with this slug, so requests to it go to their own. */
  shadowed: boolean
  /** The owner's request edits, shown as tags only (never the JSON payload). */
  strip_fast_mode: boolean
  strip_claude_code_line: boolean
  force_cache_ttl_1h: boolean
  has_request_body: boolean
}

/** `GET /api/custom-providers` — the viewer's own endpoints, then the ones shared with them. */
export type CustomProvidersResponse = {
  providers: CustomProvider[]
  shared: SharedCustomProvider[]
}

/**
 * One target of a model group.
 *
 * `account_id` null means the provider's whole pool, with its own priority and
 * failover. A pinned target dispatches on exactly that account and is skipped
 * when it is paused or gone (docs/providers.md § Model groups).
 *
 * `account_label` is resolved at read time and never stored — so an entry with
 * an `account_id` but a **null** label is a pin whose account no longer
 * exists. That combination is a state the UI has to show, not drop.
 */
export type ModelGroupTarget = {
  /** `provider/model` id this target dispatches. */
  model: string
  account_id: string | null
  account_label: string | null
}

/** Why a target cannot take a request right now; `null` while it can. */
type ModelGroupTargetReason = "benched" | "limit" | "unresolved" | "no_account"

/**
 * One target's live routing state, index-aligned with `targets`.
 *
 * `unusable_until` is an ISO timestamp, or `null` when the recovery time is
 * unknown (and always for `unresolved` / `no_account`, which no clock fixes).
 */
export type ModelGroupTargetRouting = {
  usable: boolean
  reason: ModelGroupTargetReason | null
  unusable_until: string | null
}

/**
 * The current-route indicator (docs/admin-ui.md § Groups page): what the
 * ordered walk would dispatch right now, computed server-side from the same
 * stored facts dispatch uses. `current_target_index` is `null` when no target
 * is usable.
 */
type ModelGroupRouting = {
  current_target_index: number | null
  targets: ModelGroupTargetRouting[]
}

/**
 * One callable model of a group: the name a client sends as `model` on the
 * group's endpoint, over its own ordered target list.
 */
export type ModelGroupModel = {
  /** The callable id on this group's endpoint — 1-128 chars, no whitespace, `/` allowed. */
  name: string
  /** Ordered targets — array order **is** priority. */
  targets: ModelGroupTarget[]
  /** Live routing state per target. */
  routing: ModelGroupRouting
}

/**
 * A user-defined model group — a **virtual endpoint**: a URL slug
 * under `/g/` plus the models callable on it. `GET /api/model-groups` item
 * shape — see docs/providers.md § Model groups.
 */
export type ModelGroup = {
  id: string
  /** Display label. Free text, never part of the URL. */
  name: string
  /** The endpoint's URL id: `/g/<slug>/openai/v1` and `/g/<slug>/anthropic`. Mutable. */
  slug: string
  /** The models callable on this endpoint, each with its own target list. */
  models: ModelGroupModel[]
  /** How the group orders its targets. */
  strategy: RoutingStrategy
  /**
   * The group's MCP account — one of the viewer's own Claude Code accounts whose claude.ai
   * connectors the group's launches get (docs/mcp-connectors.md) — or null.
   */
  mcp_account_id: string | null
  /** Its read-time label (custom label, else the upstream one). */
  mcp_account_label: string | null
  launch: LaunchSettings
  updated_at: string
}

/** What `kano-proxy agent launch claude-code` does without flags (docs/cli.md § Command surface). */
export type LaunchSettings = {
  chrome: boolean
  remote_control: boolean
  /** Launched sessions keep a model and effort choice of their own. */
  separate_model: boolean
}

/** What a write sends per target: the label is read-only, so it never goes back up. */
type ModelGroupTargetInput = {
  model: string
  account_id: string | null
}

/** What a write sends per model: name + targets, replacing the whole set. */
export type ModelGroupModelInput = {
  name: string
  targets: ModelGroupTargetInput[]
}

/** Server-side limits, mirrored client-side so a violation is caught before the request (docs/auth.md § Model groups). */
export const MODEL_GROUP_NAME_MAX = 64
export const MODEL_GROUP_MODEL_NAME_MAX = 128
export const MODEL_GROUP_MODELS_MAX = 20
export const MODEL_GROUP_TARGETS_MAX = 20
/** Same shape as a custom-provider slug; no reserved list — `/g/` is its own namespace. */
export const MODEL_GROUP_SLUG_RE = /^[a-z0-9](?:[a-z0-9-]{0,30}[a-z0-9])?$/

/** `POST /api/custom-providers/test` result — always HTTP 200. */
export type CustomProviderTestResult = {
  ok: boolean
  models_count?: number | null
  sample?: string[]
  note?: string
  error?: string
}

// Overview — GET /api/usage/summary. See docs/admin-ui.md
// (§ Overview page) and docs/database.md (request_logs NULL token semantics).

/** Range picker granularity: Day (hourly) / Week (daily) / Month (daily). */
export type UsageRangeKind = "day" | "week" | "month"

export type UsageRange = {
  kind: UsageRangeKind
  /** Formatted anchor string for cache key, e.g. "2026-08-28" for day/week, "2026-08" for month */
  anchor: string
  from: string
  to: string
  grain: "hour" | "day"
  /**
   * Minutes east of UTC of the calendar this range was picked in. Sent to the
   * API so it buckets rows in the same calendar (see docs/admin-ui.md).
   */
  offsetMinutes: number
}

type UsageTotals = {
  requests: number
  errors: number
  avg_latency_ms: number | null
  /** Estimated USD over priced rows; null when none is priced (docs/pricing.md). */
  cost: number | null
  /** Rows contributing to `cost` — lets the UI annotate partial coverage. */
  cost_known_requests: number
}

/**
 * One row of the per-model breakdown. `model` is the full "provider/upstream"
 * id.
 *
 * Same **(provider, model)** grain as the series, summed over the whole range:
 * requests served by different accounts, and requests addressed through a
 * group alias, fold into one row (docs/admin-ui.md § Series shape). The
 * per-request account and alias detail lives on the Logs page. Every field
 * below is a sum or a count, so any surface that wants per-model totals
 * re-aggregates these rows exactly.
 */
export type ModelUsageRow = {
  provider: string
  model: string
  requests: number
  errors: number
  prompt_tokens: number
  completion_tokens: number
  cache_read_input_tokens: number
  cache_creation_input_tokens: number
  cache_rate: number | null
  cache_known_requests: number
  cost: number | null
}

/**
 * One (bucket, provider, model) group. `bucket` is an hour key
 * ("YYYY-MM-DDTHH") on the `hour` grain, else a day key ("YYYY-MM-DD"), both in
 * the calendar `offset` names.
 * Sparse in both dimensions — a bucket carries one point per model that had
 * traffic, and the client zero-fills the bucket grid. A bucket's totals are
 * the sum over its own model points (see docs/admin-ui.md § Series shape).
 */
export type UsageSeriesPoint = {
  bucket: string
  provider: string
  model: string
  requests: number
  prompt_tokens: number
  completion_tokens: number
  cache_read_input_tokens: number
  /** Estimated USD over this group's priced rows; null when none is. */
  cost: number | null
}

export type UsageSummary = {
  /** ISO UTC inclusive lower bound of the queried range. */
  from: string
  /** ISO UTC inclusive upper bound of the queried range. */
  to: string
  /** Aggregation grain: "hour" for single days, "day" for multi-day ranges. */
  grain: "hour" | "day"
  /** Minutes east of UTC the server bucketed in; 0 means UTC keys. */
  offset: number
  totals: UsageTotals
  /** Sorted by total tokens desc (server-side). */
  models: ModelUsageRow[]
  series: UsageSeriesPoint[]
}

// Request log explorer — GET /api/logs. See docs/admin-ui.md § Logs page.

/**
 * Which kind of upstream served the request: a builtin subscription pool
 * (`oauth`) or a custom endpoint (`api`). Derived server-side from the
 * provider, never stored — so the client keeps no builtin list of its own.
 */
type LogUsageType = "oauth" | "api"

/**
 * One `request_logs` row, as the log explorer reads it.
 *
 * Nullable fields are *unreported*, not zero (docs/database.md): a token count
 * or a cost of `null` renders as an em dash, never as 0. Names come from the
 * live record when it still exists and otherwise from the snapshot stored on
 * the row at write time, so removal is the explicit `*_removed` flag, never a
 * null name — a removed key or account still reads by its last name. The
 * `api_keys` id is resolved server-side and never returned
 * (docs/admin-ui.md § Logs page).
 */
export type RequestLogRow = {
  id: string
  created_at: string
  provider: string
  /** Canonical `provider/model` id — the expanded target, even when a group alias was called. */
  model: string
  /** The group alias the client addressed; `null` for a direct call. */
  group_name: string | null
  account_id: string | null
  /** Live label, a lender's label, or the label stored at write time; `null` for rows older than that snapshot or with no account. */
  account_label: string | null
  /** True when the account is neither the viewer's own nor still shared with them — removed since the request ran. */
  account_removed: boolean
  /** The owner lending this account, when the row was served by a shared account the viewer may still see. */
  account_shared_by: string | null
  api_key_name: string | null
  /** True when the row points at an `api_keys` id that no longer resolves — the key was deleted since the request ran. */
  api_key_removed: boolean
  usage_type: LogUsageType
  status_code: number
  /** Last upstream status seen; `null` when no upstream answered (docs/logging.md). */
  upstream_status: number | null
  error_code: string | null
  latency_ms: number
  prompt_tokens: number | null
  completion_tokens: number | null
  cache_read_input_tokens: number | null
  cache_creation_input_tokens: number | null
  /** Estimated USD, filled at read time; `null` = unpriced (docs/pricing.md). */
  cost: number | null
}

/** Requests and read-time cost for one picker option; `cost` null = nothing in it priced. */
export type LogFacetTally = { requests: number; cost: number | null }

/** `GET /api/logs/facets` — what the Logs pickers count, each list most-used first. */
export type LogFacets = {
  providers: (LogFacetTally & { provider: string })[]
  models: (LogFacetTally & { provider: string; model: string })[]
  /** `models`: the alias's distinct targets in the range, most-used first. */
  groups: (LogFacetTally & { group_name: string; models: string[] })[]
  /** Rows that came through no alias. */
  direct: LogFacetTally
}

/**
 * What the model picker filters by: one canonical `provider/model`, one alias,
 * or no alias at all. `null` = every row.
 */
export type LogModelFilter =
  | { kind: "model"; value: string }
  | { kind: "group"; value: string }
  | { kind: "direct" }
  | null

export type LogsResponse = {
  /** Newest first. */
  rows: RequestLogRow[]
  /** Opaque keyset token for the next page; `null` = end of the list. Never parsed client-side. */
  next_cursor: string | null
}

// Changelog — GET /api/changelog. See docs/changelog.md.

/** One published GitHub Release. */
export type ChangelogRelease = {
  /** Release tag, e.g. "v1.11.0" — carries the leading "v". */
  tag: string
  name: string
  published_at: string
  /** GitHub release page. */
  url: string
  /** Sanitized server-side (twice — GitHub's renderer, then ours). Rendered with `v-html`. */
  body_html: string
}

export type ChangelogResponse = {
  /** Running server version, bare SemVer with no "v" prefix, e.g. "1.11.0". */
  current: string
  /** Newest published tag, e.g. "v1.11.0" — MAY carry a leading "v". */
  latest: string | null
  /** Computed server-side by numeric SemVer compare; never recompute client-side. */
  updateAvailable: boolean
  /** Newest first. */
  releases: ChangelogRelease[]
  /** False when GITHUB_REPO is unset/misconfigured — `current` is still valid. */
  available: boolean
}

// Remote Control — docs/remote-control.md.

/** One live launched Claude Code session in the server's in-memory registry. */
export type RemoteSession = {
  id: string
  title: string
  cwd: string
  started_at: number
  updated_at: number
  status: string
  queued: number
  /** The mode Claude Code's footer names now; null until it has shown one. */
  permission_mode?: string | null
  /** The names the session's model group serves. */
  models?: RemoteModel[]
}

export type RemoteModel = {
  name: string
  /** Known only when Claude Code's own catalog states it for every target. */
  context_window?: number | null
}

/** A choice Claude Code is asking for, worded as its terminal words it. */
export type RemoteDialog = {
  /** Changes whenever the dialog does, so an answer cannot reach a later one. */
  id: string
  title: string | null
  body: string[]
  question: string | null
  options: { label: string; detail: string | null }[]
  selected: number
  /** The marked option is a text field. */
  input: boolean
  cancel: boolean
  /** Its top is off the terminal screen, so title and body are missing. */
  clipped: boolean
}

export type RemoteSessionsResponse = { sessions: RemoteSession[] }
