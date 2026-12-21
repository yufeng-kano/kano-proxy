import { request as apiRequest } from "@/services/api"
import { accountReset } from "@/services/resets"
import type { ProviderId, UsageWindow } from "@/types"

/**
 * Typed client for the team routes (docs/teams.md § HTTP, implemented in
 * apps/api/crates/kano-proxy-api/src/teams/routes.rs) plus the core reads the
 * dialogs need: the caller's own provider accounts, custom endpoints and CLI
 * providers, and the model catalog. Transport, credentials and error envelopes
 * are the app's own `request` (services/api.ts).
 */

export type TeamRole = "owner" | "member"
/** `unlimited` is a grant with no ceiling: interval `total`, ceiling 0, nothing counted. */
export type LimitKind = "requests" | "usd" | "unlimited"
export type LimitInterval = "daily" | "weekly" | "monthly" | "total"

interface TeamSummary {
  id: string
  name: string
  /** The caller's own role, which decides which view the page renders. */
  role: TeamRole
}

interface TeamPerson {
  userId: string
  email: string
  name: string | null
}

/** A row of `cloud_team_limits` with the server's window computation. */
export interface TeamLimit {
  id: string
  scope: string
  kind: LimitKind
  interval: LimitInterval
  ceiling: number
  used: number
  revision: number
  resetAt: number | null
  utcOffsetMinutes: number
  nextResetAt: number | null
}

export type TeamLimitInput = Pick<TeamLimit, "scope" | "kind" | "interval" | "ceiling"> & Partial<Pick<TeamLimit, "id" | "revision" | "resetAt" | "utcOffsetMinutes" | "nextResetAt">>

export interface TeamMember extends TeamPerson {
  role: TeamRole
  /** This member's rows **in the caller's pool**: the limits the caller gives them. */
  limits: TeamLimit[]
}

/** Restricted: only teammates the sharer gave a limit may use it. Public: every teammate may. */
export type ShareAccess = "restricted" | "public"

/**
 * How this caller may use a share right now (docs/teams.md § HTTP). Upstream
 * health is the Providers page's subject; this is only the team's own gates.
 */
type ShareStatus = "active" | "limit_reached" | "cap_reached" | "no_access" | "shadowed" | "prefix_taken" | "sharing_off"

/**
 * A shared `upstream_accounts` row, reduced to what a teammate may see: a
 * builtin account, or a custom endpoint or CLI provider named by its sharer's
 * slug and never by its URL, key or device.
 */
export interface TeamShare {
  accountId: string
  /** The builtin provider id, or the endpoint's or CLI provider's slug. */
  provider: string
  kind: "account" | "endpoint" | "cli"
  label: string
  sharedBy: { userId: string; label: string }
  /** The caller is the sharer. */
  mine: boolean
  /** The sharer's switch: off lends it to nobody while every limit and cap on it stays. */
  on: boolean
  /** When the open off period began; null while on. */
  offSince: number | null
  /** Who may use it besides its sharer (docs/teams.md § Limits "Access"). */
  access: ShareAccess
  status: ShareStatus
  /** When the exhausted limit or cap next resets, when it does. */
  statusResetAt?: number | null
  /** The sharer's caps on the share (scope `share:<accountId>`), with usage; visible to whoever sees the share. */
  caps: TeamLimit[]
  /** The sharer and the team owner only: the account/model limits withdrawing it drops. */
  limitCount?: number | null
  /** The team owner only: members whose own provider of that slug shadows the endpoint. */
  shadowedFor?: string[] | null
}

/** An invitation as the owner sees it. No token: nobody ever copies one. */
export interface TeamInvite {
  id: string
  email: string
  expiresAt: number
}

/** An invitation as the invited person sees it, before they belong to a team. */
export interface TeamInvitation {
  id: string
  teamName: string
  ownerLabel: string
  createdAt: number
}

/**
 * `GET /api/team`, with the branches of that response filled in: every member
 * gets `members`, each carrying the rows of the caller's own pool, and
 * `invites` go to the owner alone, so the page reads one shape instead of
 * several. `shares` holds the caller's own shares and those they may use;
 * the team owner receives every share.
 */
export interface TeamState {
  team: TeamSummary | null
  owner: TeamPerson | null
  shares: TeamShare[]
  /** The rows teammates gave the caller, across every sharer's pool. */
  limits: TeamLimit[]
  members: TeamMember[]
  invites: TeamInvite[]
  /** No-team view: the invitations waiting for the caller. Empty once they have a team. */
  invitations: TeamInvitation[]
}

export async function getTeam(): Promise<TeamState> {
  const raw = await apiRequest<Partial<TeamState>>("/api/team")
  return {
    team: raw.team ?? null,
    owner: raw.owner ?? null,
    shares: raw.shares ?? [],
    limits: raw.limits ?? [],
    members: (raw.members ?? []).map(member => ({ ...member, limits: member.limits ?? [] })),
    invites: raw.invites ?? [],
    invitations: raw.invitations ?? [],
  }
}

/* A mutation answers `{ ok: true }` or only the part it changed, so callers
   reload `getTeam` rather than patching a half state into the cache. */

export function createTeam(name: string): Promise<{ ok: boolean }> {
  return apiRequest<{ ok: boolean }>("/api/team", { method: "POST", body: JSON.stringify({ name }) })
}

export function deleteTeam(): Promise<{ ok: boolean }> {
  return apiRequest<{ ok: boolean }>("/api/team", { method: "DELETE" })
}

/** Claims an invitation the server already addressed to this account. */
export function acceptInvitation(inviteId: string): Promise<{ ok: boolean }> {
  return apiRequest<{ ok: boolean }>("/api/team/join", { method: "POST", body: JSON.stringify({ inviteId }) })
}

export function createInvite(email: string): Promise<{ ok: boolean }> {
  return apiRequest<{ ok: boolean }>("/api/team/invites", { method: "POST", body: JSON.stringify({ email }) })
}

export function revokeInvite(inviteId: string): Promise<{ ok: boolean }> {
  return apiRequest<{ ok: boolean }>(`/api/team/invites/${encodeURIComponent(inviteId)}`, { method: "DELETE" })
}

/** The same route from the other side: the owner revokes, the invitee declines. */
export const declineInvitation = revokeInvite

/** The owner removes a member; a member passes their own id to leave. */
export function removeMember(userId: string): Promise<{ ok: boolean }> {
  return apiRequest<{ ok: boolean }>(`/api/team/members/${encodeURIComponent(userId)}`, { method: "DELETE" })
}

/** One endpoint or CLI provider the 409 refused: another member's share already holds its slug. */
export interface ShareConflict {
  accountId: string
  slug: string
  /** The label of the member whose share holds the slug. */
  sharedBy: string
}

/** `PUT /api/team/shares` answered 409: nothing was saved. */
export class ShareConflictError extends Error {
  constructor(message: string, readonly conflicts: ShareConflict[]) {
    super(message)
    this.name = "ShareConflictError"
  }
}

/**
 * Reads the conflicts out of a refused share write, or null when the failure
 * is anything else. `apiRequest` throws the core's ApiError with the parsed
 * body; the class is not exported, so the shape is checked rather than the type.
 */
export function shareConflicts(error: unknown): ShareConflict[] | null {
  if (!error || typeof error !== "object") return null
  const { status, body } = error as { status?: unknown; body?: unknown }
  if (status !== 409 || !body || typeof body !== "object") return null
  const raw = (body as { conflicts?: unknown }).conflicts
  if (!Array.isArray(raw)) return null
  const conflicts: ShareConflict[] = []
  for (const entry of raw) {
    if (!entry || typeof entry !== "object") continue
    const { accountId, slug, sharedBy } = entry as Record<string, unknown>
    if (typeof accountId !== "string" || typeof slug !== "string") continue
    // The wire names the holder as `{ userId, label }`, like a share's `sharedBy`.
    const label = sharedBy && typeof sharedBy === "object" ? (sharedBy as { label?: unknown }).label : undefined
    conflicts.push({ accountId, slug, sharedBy: typeof label === "string" ? label : "" })
  }
  return conflicts.length ? conflicts : null
}

/**
 * The full list of **the caller's own** shared accounts; other members' shares
 * are untouched. A slug collision throws `ShareConflictError`.
 */
export async function setShares(accountIds: string[]): Promise<{ ok: boolean }> {
  try {
    return await apiRequest<{ ok: boolean }>("/api/team/shares", { method: "PUT", body: JSON.stringify({ accountIds }) })
  } catch (error) {
    const conflicts = shareConflicts(error)
    if (conflicts) throw new ShareConflictError(error instanceof Error ? error.message : "", conflicts)
    throw error
  }
}

/** The sharer withdraws their share, or the team owner removes anyone's. */
export function removeShare(accountId: string): Promise<{ ok: boolean }> {
  return apiRequest<{ ok: boolean }>(`/api/team/shares/${encodeURIComponent(accountId)}`, { method: "DELETE" })
}

/**
 * The sharer's switch on one share. Answers the share as the caller now sees
 * it; a 404 means it was withdrawn meanwhile.
 */
export function setShareSharing(accountId: string, on: boolean): Promise<{ share: TeamShare }> {
  return apiRequest<{ share: TeamShare }>(`/api/team/shares/${encodeURIComponent(accountId)}/sharing`, { method: "PUT", body: JSON.stringify({ on }) })
}

/**
 * The sharer makes their share Restricted or Public. Answers the share as the
 * caller now sees it; a 404 means it was withdrawn meanwhile.
 */
export function setShareAccess(accountId: string, access: ShareAccess): Promise<{ share: TeamShare }> {
  return apiRequest<{ share: TeamShare }>(`/api/team/shares/${encodeURIComponent(accountId)}/access`, { method: "PUT", body: JSON.stringify({ access }) })
}

/** A cap row as the sharer writes it: a limit row whose scope the server fills in. */
type TeamCapInput = Omit<TeamLimitInput, "scope">

/** The sharer's full list of caps on one share (at most one per kind). */
export function setCaps(accountId: string, caps: TeamCapInput[], expectedLimits: { id: string; revision: number }[]): Promise<{ caps: TeamLimit[] }> {
  return apiRequest<{ caps: TeamLimit[] }>(`/api/team/shares/${encodeURIComponent(accountId)}/caps`, { method: "PUT", body: JSON.stringify({ caps, expectedLimits }) })
}

export function resetCap(accountId: string, cap: TeamLimit): Promise<{ cap: TeamLimit }> {
  return apiRequest(`/api/team/shares/${encodeURIComponent(accountId)}/caps/${encodeURIComponent(cap.id)}/reset`, { method: "POST", body: JSON.stringify({ revision: cap.revision }) })
}

export function saveMemberLimits(userId: string, limits: TeamLimitInput[], expectedLimits: { id: string; revision: number }[]): Promise<{ limits: TeamLimit[] }> {
  return apiRequest<{ limits: TeamLimit[] }>(`/api/team/members/${encodeURIComponent(userId)}/limits`, { method: "PUT", body: JSON.stringify({ limits, expectedLimits }) })
}

/** One (member, shared account, model) cell of `GET /api/team/usage`. */
interface TeamUsageRow {
  memberUserId: string
  memberEmail: string
  memberName?: string | null
  accountId: string
  model: string
  requests: number
  /** Estimated, from `request_logs.cost`. */
  spend: number
}

export interface TeamUsage {
  rows: TeamUsageRow[]
  /** Per account in scope, the user ids who may use it right now. */
  access: Record<string, string[]>
}

/**
 * The owner reads every share; a member reads the shares they are the sharer
 * of. `since` is epoch ms, at most 90 days back.
 */
export function fetchUsage(since: number): Promise<TeamUsage> {
  return apiRequest<TeamUsage>(`/api/team/usage?since=${encodeURIComponent(String(Math.floor(since)))}`)
}

/** The fields of the core's `GET /api/providers/:provider/accounts` rows this page uses. */
export interface ProviderAccount {
  id: string
  label: string
  /** Set when the row is someone else's account shared into this pool. */
  share?: { teamId: string; teamName: string; ownerLabel: string } | null
  /** The account's upstream usage windows, where its row reads any. */
  usage?: { windows: UsageWindow[] } | null
}

export async function listProviderAccounts(provider: ProviderId): Promise<ProviderAccount[]> {
  return (await apiRequest<{ accounts: ProviderAccount[] }>(`/api/providers/${encodeURIComponent(provider)}/accounts`)).accounts
}

/**
 * The reset a limit or cap on one of the caller's own shares follows by default
 * (docs/teams.md § Web): its account's reset as the core reads it, the same one
 * the Providers page's pace mark follows. Null for an endpoint or a CLI
 * provider, someone else's share, an account that reports none, or a read
 * that failed.
 */
export async function shareReset(share: TeamShare): Promise<number | null> {
  if (!share.mine || share.kind !== "account") return null
  try {
    const account = (await listProviderAccounts(share.provider as ProviderId)).find(row => row.id === share.accountId)
    return accountReset(account?.usage?.windows ?? [])
  } catch {
    return null
  }
}

/**
 * The fields of the core's `GET /api/custom-providers` rows the share dialog
 * uses. Never the base URL or key: the dialog has no use for them.
 */
export interface OwnEndpoint {
  id: string
  slug: string
  name: string
  format: "openai" | "anthropic"
  /** The endpoint's one `upstream_accounts` row, which is what a share names. */
  account_id: string | null
}

/** `providers` is the caller's own endpoints; teammates' lent ones come under `shared`, which this ignores. */
export async function listOwnEndpoints(): Promise<OwnEndpoint[]> {
  return (await apiRequest<{ providers: OwnEndpoint[] }>("/api/custom-providers")).providers
}

/** The fields of the core's `GET /api/cli/providers` rows the share dialog uses. */
export interface CliProviderRow {
  id: string
  slug: string
  name: string
  format: "openai" | "anthropic"
  /** The provider's internal `upstream_accounts` row, which is what a share names. */
  account_id: string | null
}

/** `providers` is the caller's own CLI providers; teammates' lent ones come under `shared`, which this ignores. */
export async function listCliProviders(): Promise<CliProviderRow[]> {
  return (await apiRequest<{ providers: CliProviderRow[] }>("/api/cli/providers")).providers
}

/** The fields of the core's `GET /api/models` entries this page uses. */
export interface CatalogEntry {
  id: string
  provider: string
  upstream: string
}

export async function listCatalogModels(): Promise<CatalogEntry[]> {
  return (await apiRequest<{ data: CatalogEntry[] }>("/api/models")).data
}

/**
 * The stored `scope` string of a limit row, parsed (docs/teams.md § Limits).
 * A row belongs to one sharer's pool: `pool:<sharer>` and
 * `pool:<sharer>/<provider>` name it, an account or model row belongs to
 * whoever shares that account.
 */
export type LimitScope =
  | { type: "pool"; sharer: string }
  | { type: "poolProvider"; sharer: string; provider: string }
  | { type: "account"; accountId: string }
  | { type: "model"; accountId: string; upstreamModel: string }

export function formatScope(scope: LimitScope): string {
  switch (scope.type) {
    case "pool":
      return `pool:${scope.sharer}`
    case "poolProvider":
      return `pool:${scope.sharer}/${scope.provider}`
    case "account":
      return `account:${scope.accountId}`
    case "model":
      return `model:${scope.accountId}/${scope.upstreamModel}`
  }
}

/** Mirrors the server's parser; null for a scope this build does not know. */
export function parseScope(raw: string): LimitScope | null {
  const separator = raw.indexOf(":")
  if (separator < 0) return null
  const prefix = raw.slice(0, separator)
  const rest = raw.slice(separator + 1)
  if (prefix === "pool") {
    // User ids never contain "/"; a provider id never does either.
    const [sharer, provider, ...extra] = rest.split("/")
    if (!sharer || extra.length) return null
    if (provider === undefined) return { type: "pool", sharer }
    return provider ? { type: "poolProvider", sharer, provider } : null
  }
  if (prefix === "account") return rest ? { type: "account", accountId: rest } : null
  if (prefix !== "model") return null
  // Account ids never contain "/", so the first slash separates the account
  // from a model name that may itself contain slashes.
  const slash = rest.indexOf("/")
  if (slash <= 0 || slash === rest.length - 1) return null
  return { type: "model", accountId: rest.slice(0, slash), upstreamModel: rest.slice(slash + 1) }
}

export function resetMemberLimit(userId: string, limit: TeamLimit): Promise<{ limit: TeamLimit }> {
  return apiRequest(`/api/team/members/${encodeURIComponent(userId)}/limits/${encodeURIComponent(limit.id)}/reset`, { method: "POST", body: JSON.stringify({ revision: limit.revision }) })
}
