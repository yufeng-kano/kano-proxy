import { resetDate } from "./time"
/**
 * How a limit row is put into words (docs/teams.md § Limits).
 *
 * Pure functions over the wire shapes, so the members table, the limits dialog
 * and the picker's read-back sentence all phrase the same row identically —
 * and so the wording is testable without mounting a component.
 */
import { teamCopy as copy } from "../i18n/copy"
import { parseScope, type LimitInterval, type LimitKind, type TeamLimit, type TeamLimitInput } from "./client"

/** How an id resolves to something a person recognises. */
export interface ScopeNames {
  provider: (provider: string) => string
  account: (accountId: string) => string
  /** Whose a pool is, as a possessive: "Your" for the viewer's own, "Mina's" for a teammate's. */
  pool: (sharerUserId: string) => string
}

/* English-only UI, so both formats are pinned to en-US rather than the browser. */
const moneyFormat = new Intl.NumberFormat("en-US", { style: "currency", currency: "USD", minimumFractionDigits: 2, maximumFractionDigits: 4 })

export const money = (value: number) => moneyFormat.format(value)
export const count = (value: number) => value.toLocaleString("en-US")

/** "Your pool", "Mina's Claude Code", "seat-A", "seat-A · claude-sonnet-5". */
export function scopeWords(raw: string, names: ScopeNames): string {
  const scope = parseScope(raw)
  if (!scope) return raw
  switch (scope.type) {
    case "pool":
      return copy.scopePool(names.pool(scope.sharer))
    case "poolProvider":
      return copy.scopePoolProvider(names.pool(scope.sharer), names.provider(scope.provider))
    case "account":
      return names.account(scope.accountId)
    case "model":
      return `${names.account(scope.accountId)} · ${scope.upstreamModel}`
  }
}

/** "10,000 requests" / "$25.00". */
export function amountWords(kind: LimitKind, value: number): string {
  return kind === "usd" ? money(value) : copy.requestsAmount(count(value), value === 1)
}

/** "per month" / "in total". */
export function intervalWords(interval: LimitInterval): string {
  switch (interval) {
    case "daily":
      return copy.perDay
    case "weekly":
      return copy.perWeek
    case "monthly":
      return copy.perMonth
    case "total":
      return copy.inTotal
  }
}

/** "seat-A · claude-sonnet-5: 500 requests per week". */
export function limitSentence(limit: TeamLimitInput, names: ScopeNames): string {
  if (limit.kind === "unlimited") return copy.unlimitedSentence(scopeWords(limit.scope, names))
  return copy.limitSentence(scopeWords(limit.scope, names), amountWords(limit.kind, limit.ceiling), intervalWords(limit.interval))
}

/** Every surface uses actual usage, including overshoot, not what is left of the limit. */
export function usageWords(limit: Pick<TeamLimit, "kind" | "used" | "ceiling">): string {
  // Nothing is counted against an unlimited row; what bounds the member is the account.
  if (limit.kind === "unlimited") return copy.unlimitedUsage
  return copy.usageOf(amountWords(limit.kind, limit.used), amountWords(limit.kind, limit.ceiling))
}

/**
 * The members table's Limits cell when a member has rows: the whole row when
 * there is exactly one, a count when there are more. LimitDetails renders the
 * empty case itself.
 */
export function limitsSummary(limits: TeamLimit[], names: ScopeNames): string {
  if (limits.length > 1) return copy.limitCount(limits.length)
  const row = limits[0]!
  return row.kind === "unlimited"
    ? limitSentence(row, names)
    : copy.limitSentence(scopeWords(row.scope, names), usageWords(row), intervalWords(row.interval))
}

/** A stored row always carries `nextResetAt`; a draft row may not have one yet. */
export function resetWords(limit: Pick<TeamLimitInput, "kind" | "nextResetAt">): string {
  if (limit.kind === "unlimited") return ""
  if (limit.nextResetAt === undefined) return copy.resetUnknown
  return limit.nextResetAt === null ? copy.neverResets : copy.nextReset(resetDate(limit.nextResetAt))
}
