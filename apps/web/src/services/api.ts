import type {
  AccountSettings,
  AccountsResponse,
  ApiKey,
  ChangelogResponse,
  CliDevice,
  CliLoginRequest,
  CliProvidersResponse,
  ConnectorUse,
  CreatedKey,
  CustomProvider,
  CustomProviderCountTokensMode,
  CustomProviderFormat,
  CustomProviderModelsMode,
  CustomProvidersResponse,
  CustomProviderTestResult,
  LoginStart,
  LogFacets,
  LogModelFilter,
  LogsResponse,
  LaunchSettings,
  ModelGroup,
  ModelGroupModelInput,
  ModelsResponse,
  ProviderId,
  RequestEdits,
  RoutingStrategy,
  SpendLimitInterval,
  UsageNotice,
  UsageSummary,
  User,
} from "@/types"

/**
 * OAuth callback sets the session cookie on the API host (127.0.0.1:8787 locally).
 * Browser calls must hit that same host so credentials:include sends the cookie.
 * Empty string = same-origin / Vite proxy (production same-hostname deploy).
 */
const API_ORIGIN = (import.meta.env.VITE_API_ORIGIN as string | undefined)?.replace(/\/$/, "") ?? ""

/** Every caller passes an absolute path (`/api/...`). */
function apiUrl(path: string): string {
  return `${API_ORIGIN}${path}`
}

/** The host clients call: VITE_API_ORIGIN locally, the page's own origin in production. */
function clientOrigin(): string {
  return API_ORIGIN || (typeof window !== "undefined" ? window.location.origin : "")
}

/** Client-facing LLM base URLs for the current deployment host. */
export function clientBaseUrls(): { openai: string; anthropic: string } {
  const origin = clientOrigin()
  return {
    openai: `${origin}/openai/v1`,
    anthropic: `${origin}/anthropic`,
  }
}

/**
 * A model group's own base URLs (docs/api.md § Group endpoints) — what a
 * client's `base_url` is set to for that group's virtual endpoint.
 */
export function groupBaseUrls(slug: string): { openai: string; anthropic: string } {
  const origin = clientOrigin()
  return {
    openai: `${origin}/g/${slug}/openai/v1`,
    anthropic: `${origin}/g/${slug}/anthropic`,
  }
}

export class ApiError extends Error {
  status: number
  body: unknown

  constructor(status: number, message: string, body?: unknown) {
    super(message)
    this.name = "ApiError"
    this.status = status
    this.body = body
  }
}

export async function request<T>(path: string, init?: RequestInit): Promise<T> {
  const res = await fetch(apiUrl(path), {
    credentials: "include",
    ...init,
    headers: {
      accept: "application/json",
      ...(init?.body ? { "content-type": "application/json" } : {}),
      ...init?.headers,
    },
  })

  const text = await res.text()
  let data: unknown = null
  if (text) {
    try {
      data = JSON.parse(text) as unknown
    } catch {
      data = text
    }
  }

  if (!res.ok) throw failure(path, res.status, data)

  return data as T
}

/** The error a refused call throws, from its path, status and parsed body. */
function failure(path: string, status: number, data: unknown): ApiError {
  const msg =
    typeof data === "object" &&
    data !== null &&
    "error" in data &&
    typeof (data as { error: unknown }).error === "string"
      ? (data as { error: string }).error
      : `Request failed (${status})`
  // The usage notice changed while the app was open: everything waits until the new
  // text is accepted (docs/admin-ui.md § Usage notice page). The notice page itself
  // only calls ungated routes, so it never lands here.
  if (status === 403 && msg === "notice_required" && window.location.pathname !== "/notice") {
    const here = window.location.pathname + window.location.search
    window.location.assign(`/notice?redirect=${encodeURIComponent(here)}`)
  }
  // The session ended while the app was open: no call can succeed until the user signs in
  // again (docs/auth.md § Admin UI). `me` is how the app asks whether there is a
  // session at all, so its 401 is an answer the router acts on, not a session that ended.
  if (status === 401 && path !== "/api/auth/me" && window.location.pathname !== "/login") {
    const here = window.location.pathname + window.location.search
    window.location.assign(`/login?redirect=${encodeURIComponent(here)}`)
  }
  return new ApiError(status, msg, data)
}

type Me = { user: User; notice: UsageNotice }

export async function fetchMe(): Promise<Me | null> {
  try {
    return await request<Me>("/api/auth/me")
  } catch (e) {
    if (e instanceof ApiError && e.status === 401) return null
    throw e
  }
}

/** Accepts the notice version the page showed; `409 notice_changed` if it is no longer current. */
export async function acceptNotice(version: string): Promise<UsageNotice> {
  const data = await request<{ notice: UsageNotice }>("/api/auth/notice", {
    method: "POST",
    body: JSON.stringify({ version }),
  })
  return data.notice
}

export async function logout(): Promise<void> {
  await request<{ ok: boolean }>("/api/auth/logout", { method: "POST" })
}

export function loginUrl(): string {
  // Full API origin so Google OAuth starts (and the cookie is set) on the API host.
  return apiUrl("/api/auth/login")
}

export async function listKeys(): Promise<ApiKey[]> {
  const data = await request<{ keys: ApiKey[] }>("/api/keys")
  return data.keys
}

export async function listConnectorUse(): Promise<ConnectorUse[]> {
  const data = await request<{ rows: ConnectorUse[] }>("/api/mcp-connector-use")
  return data.rows
}

export async function listModels(opts?: {
  refresh?: boolean
}): Promise<ModelsResponse> {
  const q = opts?.refresh ? "?refresh=true" : ""
  return request<ModelsResponse>(`/api/models${q}`)
}

/** Optional per-key spend-limit fields (docs/pricing.md); `spend_limit: null` = unlimited. */
export type KeyLimitFields = {
  spend_limit: number | null
  spend_limit_interval: SpendLimitInterval
  spend_limit_include_oauth: boolean
}

export async function createKey(name?: string, limits?: KeyLimitFields): Promise<CreatedKey> {
  return request<CreatedKey>("/api/keys", {
    method: "POST",
    body: JSON.stringify({ name: name?.trim() || "default", ...limits }),
  })
}

export async function updateKey(
  id: string,
  patch: { name?: string } & Partial<KeyLimitFields>,
): Promise<ApiKey> {
  return request<ApiKey>(`/api/keys/${encodeURIComponent(id)}`, {
    method: "PATCH",
    body: JSON.stringify(patch),
  })
}

export async function revokeKey(id: string): Promise<void> {
  await request<{ ok: boolean }>(`/api/keys/${encodeURIComponent(id)}`, {
    method: "DELETE",
  })
}

export async function listAccounts(
  provider: ProviderId,
  opts?: { refresh?: boolean },
): Promise<AccountsResponse> {
  const q = opts?.refresh ? "?refresh=true" : ""
  return request<AccountsResponse>(`/api/providers/${provider}/accounts${q}`)
}

/**
 * Writes the pool's whole order, first routed first (docs/auth.md). `ids` must
 * list every row the accounts read returned — own and shared — exactly once.
 */
export async function reorderAccounts(
  provider: ProviderId,
  ids: string[],
): Promise<void> {
  await request<{ ok: boolean }>(`/api/providers/${provider}/accounts/order`, {
    method: "PUT",
    body: JSON.stringify({ ids }),
  })
}

/** Clears the bench so the account is eligible again. Not a lock. */
export async function unpauseAccount(
  provider: ProviderId,
  id: string,
): Promise<void> {
  await request<{ ok: boolean }>(
    `/api/providers/${provider}/accounts/${encodeURIComponent(id)}/unpause`,
    { method: "POST" },
  )
}

/**
 * Saves the Edit account dialog in one write (docs/auth.md): the display name
 * (`null` clears it and the row falls back to the upstream identity), Codex's
 * credit opt-in and the request-edit switches. Keys left out keep their stored
 * value. Returns what the server stored, so the caller paints that rather than
 * what it sent.
 */
export async function updateAccountSettings(
  provider: ProviderId,
  id: string,
  patch: Partial<AccountSettings>,
): Promise<AccountSettings> {
  const data = await request<{ ok: boolean } & AccountSettings>(
    `/api/providers/${provider}/accounts/${encodeURIComponent(id)}`,
    { method: "PATCH", body: JSON.stringify(patch) },
  )
  return {
    custom_label: data.custom_label,
    allow_credits: data.allow_credits,
    strip_fast_mode: data.strip_fast_mode,
    strip_claude_code_line: data.strip_claude_code_line,
    force_cache_ttl_1h: data.force_cache_ttl_1h,
  }
}

/**
 * Writes some of one custom endpoint's or CLI provider's request edits
 * (docs/auth.md), through the same PATCH as `updateAccountSettings`; keys left
 * out keep their stored value. `provider` is the endpoint's or CLI provider's
 * slug, with its `account_id`. Returns what the server stored, so the caller paints that
 * rather than what it sent.
 */
export async function updateAccountEdits(
  provider: string,
  id: string,
  patch: Partial<RequestEdits>,
): Promise<RequestEdits> {
  const data = await request<{ ok: boolean } & RequestEdits>(
    `/api/providers/${encodeURIComponent(provider)}/accounts/${encodeURIComponent(id)}`,
    { method: "PATCH", body: JSON.stringify(patch) },
  )
  return {
    strip_fast_mode: data.strip_fast_mode,
    strip_claude_code_line: data.strip_claude_code_line,
    force_cache_ttl_1h: data.force_cache_ttl_1h,
    request_body: data.request_body ?? null,
  }
}

export async function removeAccount(
  provider: ProviderId,
  id: string,
): Promise<void> {
  await request<{ ok: boolean }>(
    `/api/providers/${provider}/accounts/${encodeURIComponent(id)}`,
    { method: "DELETE" },
  )
}

/**
 * With `accountId`, the login re-binds that existing row in place — same id,
 * order, name and group pins — instead of adding an account (docs/auth.md).
 */
export async function startLogin(provider: ProviderId, accountId?: string): Promise<LoginStart> {
  return request<LoginStart>(`/api/providers/${provider}/login`, {
    method: "POST",
    body: accountId ? JSON.stringify({ account_id: accountId }) : undefined,
  })
}

export async function completeLogin(
  provider: ProviderId,
  loginId: string,
  body: { code?: string },
): Promise<void> {
  await request<{ ok: boolean }>(`/api/providers/${provider}/login/${encodeURIComponent(loginId)}/complete`, {
    method: "POST",
    body: JSON.stringify(body),
  })
}

export async function importAccount(
  provider: ProviderId,
  body: {
    access_token: string
    refresh_token?: string
    label?: string
  },
): Promise<void> {
  await request<{ ok: boolean; id: string }>(`/api/providers/${provider}/accounts/import`, {
    method: "POST",
    body: JSON.stringify(body),
  })
}

// Custom providers — user-defined BYO OpenAI-/Anthropic-compatible endpoints.
// Session-cookie auth, same as the routes above. See docs/auth.md.

export async function listCustomProviders(): Promise<CustomProvidersResponse> {
  return request<CustomProvidersResponse>("/api/custom-providers")
}

export async function createCustomProvider(body: {
  name: string
  slug: string
  format: CustomProviderFormat
  base_url: string
  api_key: string
  /** `openai` format only; defaults to `"estimate"`. See docs/providers.md. */
  count_tokens_mode?: CustomProviderCountTokensMode
  /** `openai` format + `count_tokens_mode === "url"` only; a complete URL, not a base. */
  count_tokens_url?: string
  models_mode?: CustomProviderModelsMode
  manual_models?: string[]
}): Promise<CustomProvider> {
  return request<CustomProvider>("/api/custom-providers", {
    method: "POST",
    body: JSON.stringify(body),
  })
}

/**
 * Omitted/empty `api_key` keeps the stored key. `format` is immutable.
 *
 * `count_tokens_mode` (`openai` only): `"estimate"` and `"off"` clear any
 * stored `count_tokens_url`; `"url"` requires a valid `count_tokens_url`
 * (docs/auth.md § Custom endpoint keys).
 */
export async function updateCustomProvider(
  id: string,
  body: {
    name?: string
    /** A differing value renames the model prefix (docs/auth.md § Custom endpoint keys). */
    slug?: string
    base_url?: string
    api_key?: string
    count_tokens_mode?: CustomProviderCountTokensMode
    count_tokens_url?: string
    models_mode?: CustomProviderModelsMode
    manual_models?: string[]
  },
): Promise<CustomProvider> {
  return request<CustomProvider>(`/api/custom-providers/${encodeURIComponent(id)}`, {
    method: "PUT",
    body: JSON.stringify(body),
  })
}

/**
 * Rewrites the display order of every custom endpoint in one call: `ids` must
 * list all of the user's providers exactly once, in the desired order. Returns
 * the full list in the new order. Display only — it does not affect routing.
 */
export async function reorderCustomProviders(ids: string[]): Promise<CustomProvider[]> {
  const data = await request<{ providers: CustomProvider[] }>("/api/custom-providers/order", {
    method: "PUT",
    body: JSON.stringify({ ids }),
  })
  return data.providers
}

/** Removes the provider and its stored key(s). */
export async function deleteCustomProvider(id: string): Promise<void> {
  await request<{ ok: boolean }>(`/api/custom-providers/${encodeURIComponent(id)}`, {
    method: "DELETE",
  })
}

/** Clears the bench so the endpoint is eligible again. Not a lock. */
export async function unpauseCustomProvider(id: string): Promise<void> {
  await request<{ ok: boolean }>(
    `/api/custom-providers/${encodeURIComponent(id)}/unpause`,
    { method: "POST" },
  )
}

/**
 * Connectivity probe. Pass unsaved form values (`format`/`base_url`/`api_key`)
 * pre-save, or `{id, base_url?}` to test with a saved provider's stored key.
 * Always resolves — the endpoint responds 200 with `ok:false` on failure.
 */
export async function testCustomProvider(
  body:
    | { format: CustomProviderFormat; base_url: string; api_key: string }
    | { id: string; base_url?: string },
): Promise<CustomProviderTestResult> {
  return request<CustomProviderTestResult>("/api/custom-providers/test", {
    method: "POST",
    body: JSON.stringify(body),
  })
}

// CLI devices and providers — the kano-proxy CLI's server-side management
// (docs/auth.md § CLI devices and providers). Session-cookie auth.

export async function listCliDevices(): Promise<CliDevice[]> {
  const data = await request<{ devices: CliDevice[] }>("/api/cli/devices")
  return data.devices
}

/** Display name only — the sign-in and its providers are untouched. */
export async function renameCliDevice(id: string, name: string): Promise<void> {
  await request<{ ok: boolean }>(`/api/cli/devices/${encodeURIComponent(id)}`, {
    method: "PATCH",
    body: JSON.stringify({ name }),
  })
}

/** Deletes the device; idempotent. Live tunnels die at access-token expiry (docs/cli.md). */
export async function revokeCliDevice(id: string): Promise<void> {
  await request<{ ok: boolean }>(`/api/cli/devices/${encodeURIComponent(id)}`, {
    method: "DELETE",
  })
}

export async function listCliProviders(): Promise<CliProvidersResponse> {
  const data = await request<CliProvidersResponse>("/api/cli/providers")
  return { providers: data.providers, shared: data.shared ?? [] }
}

/** Display name only — slug and format are immutable. */
export async function renameCliProvider(id: string, name: string): Promise<void> {
  await request<{ ok: boolean }>(`/api/cli/providers/${encodeURIComponent(id)}`, {
    method: "PATCH",
    body: JSON.stringify({ name }),
  })
}

/** Removes the provider and force-closes any live tunnel socket. */
export async function deleteCliProvider(id: string): Promise<void> {
  await request<{ ok: boolean }>(`/api/cli/providers/${encodeURIComponent(id)}`, {
    method: "DELETE",
  })
}

export async function getCliLoginRequest(id: string): Promise<CliLoginRequest> {
  return request<CliLoginRequest>(`/api/cli/login-requests/${encodeURIComponent(id)}`)
}

/** The returned code is shown exactly once — only its hash survives server-side. */
export async function approveCliLoginRequest(id: string): Promise<string> {
  const data = await request<{ ok: boolean; code: string }>(
    `/api/cli/login-requests/${encodeURIComponent(id)}/approve`,
    { method: "POST" },
  )
  return data.code
}

export async function denyCliLoginRequest(id: string): Promise<void> {
  await request<{ ok: boolean }>(`/api/cli/login-requests/${encodeURIComponent(id)}/deny`, {
    method: "POST",
  })
}

// Model groups — virtual endpoints whose model names map to ordered
// provider/model targets. Session-cookie auth, same as the routes above.
// See docs/auth.md § Model groups.

export async function listModelGroups(): Promise<ModelGroup[]> {
  const data = await request<{ groups: ModelGroup[] }>("/api/model-groups")
  return data.groups
}

/**
 * `name` is the display label; `slug` is the endpoint's URL id; `models` are
 * the callable names, each with its targets. Targets go up as
 * `{model, account_id}` objects — a bare string is still accepted by the API
 * as shorthand for an unpinned target, but sending objects keeps the pin
 * explicit, including when it is deliberately null.
 */
export async function createModelGroup(body: {
  name: string
  slug: string
  models: ModelGroupModelInput[]
  strategy?: RoutingStrategy
  /** An own Claude Code account id, or null for none (docs/mcp-connectors.md). */
  mcp_account_id?: string | null
  launch?: Partial<LaunchSettings>
}): Promise<ModelGroup> {
  return request<ModelGroup>("/api/model-groups", {
    method: "POST",
    body: JSON.stringify(body),
  })
}

/**
 * `models`, when sent, replaces the whole set — there is no per-entry
 * patching, because each model's target order *is* the routing priority and
 * the model set is saved as one unit. Changing `slug` moves the endpoint URL
 * immediately.
 */
export async function updateModelGroup(
  id: string,
  body: {
    name?: string
    slug?: string
    models?: ModelGroupModelInput[]
    strategy?: RoutingStrategy
    /** `null` clears the MCP account. */
    mcp_account_id?: string | null
    launch?: Partial<LaunchSettings>
  },
): Promise<ModelGroup> {
  return request<ModelGroup>(`/api/model-groups/${encodeURIComponent(id)}`, {
    method: "PUT",
    body: JSON.stringify(body),
  })
}

export async function deleteModelGroup(id: string): Promise<void> {
  await request<{ ok: boolean }>(`/api/model-groups/${encodeURIComponent(id)}`, {
    method: "DELETE",
  })
}

// Overview — session auth, same as the routes above. See docs/admin-ui.md § Overview page.

/** Aggregates over `request_logs` for one local-calendar date range. */
export async function getUsageSummary(range: {
  from: string
  to: string
  grain: "hour" | "day"
  /** Bucket calendar, minutes east of UTC — see docs/admin-ui.md. */
  offsetMinutes: number
}): Promise<UsageSummary> {
  const q = new URLSearchParams({
    from: range.from,
    to: range.to,
    grain: range.grain,
    offset: String(range.offsetMinutes),
  })
  return request<UsageSummary>(`/api/usage/summary?${q.toString()}`)
}

// Request logs — session auth. See docs/admin-ui.md § Logs page.

type LogsFilterParams = {
  /** Exact provider slug; omitted = every provider, including deleted ones. */
  provider?: string
  /** Exact model, exact alias, or no alias. */
  modelFilter?: LogModelFilter
  /** Only rows that failed (`error_code` set or `status_code >= 400`). */
  errorsOnly?: boolean
}

function setLogsFilters(q: URLSearchParams, params: LogsFilterParams | undefined) {
  if (params?.provider) q.set("provider", params.provider)
  const filter = params?.modelFilter
  if (filter?.kind === "model") q.set("model", filter.value)
  if (filter?.kind === "group") q.set("group", filter.value)
  if (filter?.kind === "direct") q.set("direct", "1")
  if (params?.errorsOnly) q.set("errors", "1")
}

/**
 * One page of the caller's own `request_logs` rows, newest first. `cursor` is
 * the previous page's `next_cursor` and is passed straight back — it is opaque
 * by contract, so nothing here reads inside it.
 */
export async function listLogs(
  params?: LogsFilterParams & { limit?: number; cursor?: string },
): Promise<LogsResponse> {
  const q = new URLSearchParams()
  if (params?.limit !== undefined) q.set("limit", String(params.limit))
  if (params?.cursor) q.set("cursor", params.cursor)
  setLogsFilters(q, params)
  const query = q.toString()
  return request<LogsResponse>(`/api/logs${query ? `?${query}` : ""}`)
}

/** Requests and cost per provider, model and alias inside `[from, to]` — the pickers' counts. */
export async function getLogFacets(range: { from: string; to: string }): Promise<LogFacets> {
  const q = new URLSearchParams(range)
  return request<LogFacets>(`/api/logs/facets?${q.toString()}`)
}

/**
 * Downloads every row matching the range and filters as a file. Fetched rather
 * than navigated to, so the session cookie goes with it the same way it does
 * for every other call, and a refusal surfaces as an error instead of a page
 * of JSON in a new tab.
 */
export async function downloadLogsExport(
  params: LogsFilterParams & {
    from: string
    to: string
    format: "csv" | "json"
    /** Field keys in output order; omitted = every field. */
    columns?: string[]
    /** Minutes east of UTC, for the CSV's local times. */
    offsetMinutes: number
  },
): Promise<void> {
  const q = new URLSearchParams({
    from: params.from,
    to: params.to,
    format: params.format,
    offset: String(params.offsetMinutes),
  })
  if (params.columns) q.set("columns", params.columns.join(","))
  setLogsFilters(q, params)
  const res = await fetch(apiUrl(`/api/logs/export?${q.toString()}`), { credentials: "include" })
  if (!res.ok) {
    let data: unknown = null
    try {
      data = await res.json()
    } catch {
      /* a non-JSON refusal keeps the status line */
    }
    throw failure("/api/logs/export", res.status, data)
  }
  // Held whole before saving: a page cannot hand a stream to the downloads
  // folder without the File System Access API, which Safari and Firefox lack.
  const blob = await res.blob()
  const filename =
    /filename="([^"]+)"/.exec(res.headers.get("content-disposition") ?? "")?.[1] ??
    `kano-proxy-logs.${params.format}`
  const url = URL.createObjectURL(blob)
  const link = document.createElement("a")
  link.href = url
  link.download = filename
  document.body.append(link)
  link.click()
  link.remove()
  // Revoked later: some browsers start reading the URL only after click() returns.
  setTimeout(() => URL.revokeObjectURL(url), 60_000)
}

// Changelog — session auth. See docs/changelog.md.

/** Running version + published GitHub Releases. `?refresh=true` bypasses the server's 1h changelog cache. */
export async function getChangelog(opts?: {
  refresh?: boolean
}): Promise<ChangelogResponse> {
  const q = opts?.refresh ? "?refresh=true" : ""
  return request<ChangelogResponse>(`/api/changelog${q}`)
}
