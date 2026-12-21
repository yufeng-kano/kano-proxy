import type { TeamLimit, TeamState } from "./client"
export const TEAM_CACHE_TTL = 120_000
/**
 * The historical storage prefix, kept so a cache written by an earlier release
 * is still read and cleared on sign-out. A storage identifier, not a name.
 */
const PREFIX = "kano-proxy-cloud:team:"
interface CacheStorage { getItem(key: string): string | null; setItem(key: string, value: string): void; removeItem(key: string): void }
interface Envelope { v: 3; savedAt: number; data: TeamState }
const record = (value: unknown): value is Record<string, unknown> => !!value && typeof value === "object" && !Array.isArray(value)
const count = (value: unknown): value is number => Number.isSafeInteger(value) && (value as number) >= 0
const amount = (value: unknown): value is number => typeof value === "number" && Number.isFinite(value) && value >= 0
const text = (value: unknown): value is string => typeof value === "string"
const role = (value: unknown): boolean => value === "owner" || value === "member"

function isLimit(value: unknown): value is TeamLimit {
  if (!record(value) || !text(value.id) || !text(value.scope)) return false
  if (!["requests", "usd", "unlimited"].includes(String(value.kind))) return false
  if (!["daily", "weekly", "monthly", "total"].includes(String(value.interval))) return false
  if (!count(value.revision) || !(value.resetAt === null || count(value.resetAt)) || !(value.nextResetAt === null || count(value.nextResetAt))) return false
  if (!Number.isInteger(value.utcOffsetMinutes) || (value.utcOffsetMinutes as number) < -720 || (value.utcOffsetMinutes as number) > 840) return false
  return amount(value.ceiling) && amount(value.used)
}
const STATUSES = ["active", "limit_reached", "cap_reached", "no_access", "shadowed", "prefix_taken", "sharing_off"]
/** A share as the pool table renders it, sharer and status included on every row. */
function isShare(value: unknown): boolean {
  if (!record(value) || !text(value.accountId) || !text(value.provider) || !text(value.label)) return false
  if (value.kind !== "account" && value.kind !== "endpoint" && value.kind !== "cli") return false
  if (!record(value.sharedBy) || !text(value.sharedBy.userId) || !text(value.sharedBy.label)) return false
  if (typeof value.mine !== "boolean" || !STATUSES.includes(String(value.status))) return false
  if (typeof value.on !== "boolean" || !(value.offSince === null || count(value.offSince))) return false
  if (value.access !== "restricted" && value.access !== "public") return false
  return Array.isArray(value.caps) && value.caps.every(isLimit)
}
function isPerson(value: unknown): boolean {
  return record(value) && text(value.userId) && text(value.email) && (value.name === null || text(value.name))
}
function isTeamState(value: unknown): value is TeamState {
  if (!record(value)) return false
  const { team, owner, shares, limits, members, invites, invitations } = value
  if (team !== null && !(record(team) && text(team.id) && text(team.name) && role(team.role))) return false
  if (owner !== null && !isPerson(owner)) return false
  if (![shares, limits, members, invites, invitations].every(Array.isArray)) return false
  if (!(shares as unknown[]).every(isShare)) return false
  if (!(limits as unknown[]).every(isLimit)) return false
  if (!(members as unknown[]).every(member => isPerson(member) && record(member) && role(member.role) && Array.isArray(member.limits) && member.limits.every(isLimit))) return false
  if (!(invites as unknown[]).every(invite => record(invite) && text(invite.id) && text(invite.email) && count(invite.expiresAt))) return false
  return (invitations as unknown[]).every(invitation => record(invitation) && text(invitation.id) && text(invitation.teamName) && text(invitation.ownerLabel) && count(invitation.createdAt))
}
export function readTeamCache(storage: CacheStorage, userId: string): Envelope | null {
  try {
    const raw: unknown = JSON.parse(storage.getItem(PREFIX + userId) ?? "null")
    return record(raw) && raw.v === 3 && count(raw.savedAt) && isTeamState(raw.data) ? raw as unknown as Envelope : null
  } catch { return null }
}
export function writeTeamCache(storage: CacheStorage, userId: string, data: TeamState, now = Date.now()): void {
  try { storage.setItem(PREFIX + userId, JSON.stringify({ v: 3, savedAt: now, data })) } catch { /* Storage can be full or disabled. */ }
}
export function clearTeamCache(storage: CacheStorage, userId: string): void {
  try { storage.removeItem(PREFIX + userId) } catch { /* Storage is optional. */ }
}
