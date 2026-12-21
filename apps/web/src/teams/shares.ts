/**
 * The shared pool put into words and numbers (docs/teams.md § Web): a share's
 * status as this caller sees it, its caps, who may use it, and the usage reads
 * folded into the tables. Pure functions over the wire shapes, so every
 * surface phrases a share identically and the rules are testable without a DOM.
 */
import { teamCopy as copy } from "../i18n/copy"
import { parseScope, type TeamLimit, type TeamMember, type TeamShare, type TeamUsage } from "./client"
import { amountWords, intervalWords, usageWords } from "./summary"
import { shortDate } from "./time"

type StatusTone = "ok" | "warn" | "muted" | "off"

/** A dot, a word, and for anything but active the one line that says why. */
export function statusView(share: Pick<TeamShare, "status" | "statusResetAt" | "provider" | "sharedBy" | "offSince">, offset?: number): { tone: StatusTone; label: string; reason: string } {
  const when = share.statusResetAt ? shortDate(share.statusResetAt, offset) : ""
  switch (share.status) {
    case "active":
      return { tone: "ok", label: copy.status.active, reason: "" }
    case "limit_reached":
      return { tone: "warn", label: copy.status.limitReached, reason: when ? copy.limitResets(when) : copy.limitUsedUp }
    case "cap_reached":
      return { tone: "warn", label: copy.status.capReached, reason: when ? copy.capResets(when) : copy.capUsedUp }
    case "no_access":
      return { tone: "muted", label: copy.status.noAccess, reason: copy.noAccessReason(share.sharedBy.label) }
    case "shadowed":
      return { tone: "muted", label: copy.status.unavailable, reason: copy.shadowedReason(share.provider) }
    case "prefix_taken":
      // Two shares hold the slug and neither resolves; the reason names no winner.
      return { tone: "muted", label: copy.status.unavailable, reason: copy.prefixTakenReason(share.provider) }
    case "sharing_off":
      // Never Paused (an upstream bench) or Unavailable (a slug clash): the sharer chose this.
      return { tone: "off", label: copy.status.sharingOff, reason: share.offSince ? copy.turnedOffBy(share.sharedBy.label, shortDate(share.offSince, offset)) : "" }
    default:
      return { tone: "muted", label: String(share.status), reason: "" }
  }
}

/** "Cap $1.45 / $20.00 per week". */
export function capWords(cap: Pick<TeamLimit, "kind" | "used" | "ceiling" | "interval">): string {
  return copy.capLine(usageWords(cap), intervalWords(cap.interval))
}

/** "$20.00 per week": a cap's own ceiling, the way the cap dialog lists it. */
export function capSentence(cap: Pick<TeamLimit, "kind" | "ceiling" | "interval">): string {
  return copy.limitAmount(amountWords(cap.kind, cap.ceiling), intervalWords(cap.interval))
}

/** How full a cap is, 0–100, for its meter; an overshoot reads as full. */
export function capPercent(cap: Pick<TeamLimit, "used" | "ceiling">): number {
  if (cap.ceiling <= 0) return cap.used > 0 ? 100 : 0
  return Math.max(0, Math.min(100, Math.round((cap.used / cap.ceiling) * 100)))
}

/**
 * Whether a member's limit row reaches a share (docs/teams.md § Limits): the
 * share's sharer's whole pool, one builtin provider in it (a custom slug is
 * never a provider scope), the account itself, or one of its models. A row in
 * another sharer's pool, and a cap, reach nothing here.
 */
export function coversShare(scope: string, share: Pick<TeamShare, "accountId" | "provider" | "kind" | "sharedBy">): boolean {
  const parsed = parseScope(scope)
  if (!parsed) return false
  switch (parsed.type) {
    case "pool":
      return parsed.sharer === share.sharedBy.userId
    case "poolProvider":
      return parsed.sharer === share.sharedBy.userId && share.kind === "account" && parsed.provider === share.provider
    case "account":
    case "model":
      return parsed.accountId === share.accountId
  }
}

/**
 * "Members with access" on the viewer's own Restricted share: everyone but
 * the sharer whose rows in the viewer's pool cover it, with the rows that do.
 * Read from the members' limits (which carry the viewer's pool) rather than
 * from the share, so it says why each name is there. A Public share is
 * everyone's and the table says so instead.
 */
export function accessFor(share: TeamShare, members: TeamMember[]): { member: TeamMember; limits: TeamLimit[]; shadowed: boolean }[] {
  const shadowed = new Set(share.shadowedFor ?? [])
  return members
    .filter(member => member.userId !== share.sharedBy.userId)
    .map(member => ({ member, limits: member.limits.filter(limit => coversShare(limit.scope, share)), shadowed: shadowed.has(member.userId) }))
    .filter(entry => entry.limits.length > 0)
}

/** The pool reads in provider order, then label, so the badges group without headings. */
export function sortShares(shares: TeamShare[]): TeamShare[] {
  return [...shares].sort((a, b) => a.provider.localeCompare(b.provider) || a.label.localeCompare(b.label))
}

/**
 * The Pool tab's rows (docs/teams.md § Web "Pool tab"): the viewer's own
 * shares first, then each teammate's grouped by sharer, each group in
 * provider then label order. A teammate's Restricted share none of the
 * viewer's limits covers is left out: only the team owner receives those,
 * to administer from Members.
 */
export function poolRows(shares: TeamShare[], myLimits: Pick<TeamLimit, "scope">[]): TeamShare[] {
  const usable = (share: TeamShare) => share.mine || share.access === "public" || myLimits.some(limit => coversShare(limit.scope, share))
  return sortShares(shares.filter(usable)).sort(
    (a, b) => Number(b.mine) - Number(a.mine) || (a.mine ? 0 : a.sharedBy.label.localeCompare(b.sharedBy.label) || a.sharedBy.userId.localeCompare(b.sharedBy.userId)),
  )
}

/** Who may read a share's usage: the owner on every share, a sharer on their own. */
export const canSeeUsage = (share: Pick<TeamShare, "mine">, isOwner: boolean) => isOwner || share.mine

/** The trash: a sharer removes their own from the team, the owner anyone's. */
export const canRemove = (share: Pick<TeamShare, "mine">, isOwner: boolean) => share.mine || isOwner

/** Whether a limit row names one share (`account:` or `model:`) that its sharer turned off. */
export function namesOffShare(scope: string, shares: Pick<TeamShare, "accountId" | "on">[]): boolean {
  const parsed = parseScope(scope)
  if (parsed?.type !== "account" && parsed?.type !== "model") return false
  return shares.some(share => share.accountId === parsed.accountId && !share.on)
}

/* --- Usage ---------------------------------------------------------------- */

export const USAGE_RANGES = ["today", "week", "month"] as const
export type UsageRange = (typeof USAGE_RANGES)[number]

const DAY = 86_400_000

/** Today is since local midnight; the other two are rolling windows ending now. */
export function rangeSince(range: UsageRange, now = Date.now()): number {
  if (range === "today") {
    const midnight = new Date(now)
    midnight.setHours(0, 0, 0, 0)
    return midnight.getTime()
  }
  return now - (range === "week" ? 7 : 30) * DAY
}

export interface UsageTotal {
  requests: number
  spend: number
}

export interface MemberUsage extends UsageTotal {
  userId: string
  label: string
}

const add = (into: UsageTotal, row: UsageTotal) => {
  into.requests += row.requests
  into.spend += row.spend
}

/** A person's name as the members list knows it, falling back to what the usage row carries, then the id. */
export function personLabel(userId: string, members: TeamMember[], fallback = ""): string {
  const member = members.find(entry => entry.userId === userId)
  return member?.name || member?.email || fallback || userId
}

/** The Usage tab's by-member table: one row per person who used anything, most spend first, and the team total. */
export function usageByMember(usage: TeamUsage, members: TeamMember[]): { rows: MemberUsage[]; total: UsageTotal } {
  const byUser = new Map<string, MemberUsage>()
  const total: UsageTotal = { requests: 0, spend: 0 }
  for (const row of usage.rows) {
    let entry = byUser.get(row.memberUserId)
    if (!entry) {
      entry = { userId: row.memberUserId, label: personLabel(row.memberUserId, members, row.memberName || row.memberEmail), requests: 0, spend: 0 }
      byUser.set(row.memberUserId, entry)
    }
    add(entry, row)
    add(total, row)
  }
  return { rows: [...byUser.values()].sort((a, b) => b.spend - a.spend || b.requests - a.requests), total }
}

/** The by-account table: every share in scope, used or not, most spend first. */
export function usageByAccount(usage: TeamUsage, shares: TeamShare[]): (UsageTotal & { share: TeamShare })[] {
  const totals = new Map<string, UsageTotal>()
  for (const row of usage.rows) {
    const entry = totals.get(row.accountId) ?? { requests: 0, spend: 0 }
    add(entry, row)
    totals.set(row.accountId, entry)
  }
  return shares
    .map(share => ({ share, ...(totals.get(share.accountId) ?? { requests: 0, spend: 0 }) }))
    .sort((a, b) => b.spend - a.spend || b.requests - a.requests || a.share.label.localeCompare(b.share.label))
}

interface WhoUsedRow extends MemberUsage {
  /** Percent of the account's spend, 0–100. */
  share: number
  models: { model: string; requests: number; spend: number }[]
}

/**
 * The Who used dialog: one row per person who may use the account right now
 * (`access`), zero rows included, plus anyone who used it in the range and
 * has since lost access. Most spend first; a zero row sits last.
 */
export function whoUsed(usage: TeamUsage, accountId: string, members: TeamMember[]): { rows: WhoUsedRow[]; total: UsageTotal } {
  const byUser = new Map<string, WhoUsedRow>()
  const entry = (userId: string, fallback?: string) => {
    let row = byUser.get(userId)
    if (!row) {
      row = { userId, label: personLabel(userId, members, fallback), requests: 0, spend: 0, share: 0, models: [] }
      byUser.set(userId, row)
    }
    return row
  }
  for (const userId of usage.access[accountId] ?? []) entry(userId)
  const total: UsageTotal = { requests: 0, spend: 0 }
  for (const row of usage.rows) {
    if (row.accountId !== accountId) continue
    const person = entry(row.memberUserId, row.memberName || row.memberEmail)
    add(person, row)
    add(total, row)
    person.models.push({ model: row.model, requests: row.requests, spend: row.spend })
  }
  const rows = [...byUser.values()]
  for (const row of rows) {
    row.share = total.spend > 0 ? Math.round((row.spend / total.spend) * 100) : 0
    row.models.sort((a, b) => b.spend - a.spend || b.requests - a.requests)
  }
  rows.sort((a, b) => b.spend - a.spend || b.requests - a.requests || a.label.localeCompare(b.label))
  return { rows, total }
}

/**
 * What withdrawing a share takes with it besides the share: its caps, and the
 * account/model limits that name it (`limitCount`, which only the sharer and
 * the owner receive). Empty when it takes nothing, or when that is unknown.
 */
export function dropsWords(share: Pick<TeamShare, "caps" | "limitCount">): string {
  const parts: string[] = []
  if (share.caps.length) parts.push(copy.dropsCaps(share.caps.length))
  if (share.limitCount) parts.push(copy.dropsLimits(share.limitCount))
  return copy.list(parts)
}

/** Who reads the Members tab: the signed-in user and whether they own the team. */
export type MembersViewer = { id: string | null; isOwner: boolean }

export type MemberAction = "limits" | "shares" | "remove"

/**
 * The Members tab's Edit menu on one row (docs/teams.md § Web "Members tab"):
 * a viewer who shares something gives limits in their own pool to everyone
 * but themself; the owner takes out anyone's shares and removes anyone but
 * themself; everyone edits their own shares. Empty means the row has no Edit
 * for this viewer. `shareCount` is what the row's member shares,
 * `viewerShares` what the viewer does.
 */
export function memberActions(member: Pick<TeamMember, "userId" | "role">, viewer: MembersViewer, shareCount: number, viewerShares: number): MemberAction[] {
  const own = viewer.id !== null && member.userId === viewer.id
  const actions: MemberAction[] = []
  if (!own && viewerShares > 0) actions.push("limits")
  if (own || (viewer.isOwner && shareCount > 0)) actions.push("shares")
  if (viewer.isOwner && member.role !== "owner") actions.push("remove")
  return actions
}

/** Whose shares the Members tab lists on a row: the owner reads every row's, a member only their own. */
export const showsSharesOf = (member: Pick<TeamMember, "userId">, viewer: MembersViewer) =>
  viewer.isOwner || (viewer.id !== null && member.userId === viewer.id)

/** One member's shares, in pool order: what the owner's Member shares dialog lists. */
export const sharesBy = (shares: TeamShare[], userId: string) => sortShares(shares.filter(share => share.sharedBy.userId === userId))
