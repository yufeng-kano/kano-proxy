/**
 * Upstream resets: the one place every schedule that follows them reads them.
 * The pace mark's days follow a window's own reset (`windowReset`,
 * services/pace.ts); a team limit on a whole account follows `accountReset`
 * (teams/client.ts reads it from here), which is the `windowReset` of the
 * account's account-wide window. So a Week bar's pace and a limit on that
 * account turn over together.
 *
 * Upstream reports each usage window's next reset as `resets_at`. A schedule
 * that follows it turns over there and every whole period before and after it.
 */
import type { UsageWindow } from "@/types"

export const DAY_MS = 86_400_000

/** A window's reset in epoch ms, or null when upstream sent none or one that does not parse. */
export function windowReset(window: UsageWindow): number | null {
  const at = window.resets_at ? Date.parse(window.resets_at) : NaN
  return Number.isNaN(at) ? null : at
}

/** The last turnover at or before `ms` of a schedule that turns over at `resetsAt` and every `periodMs` around it. */
export function turnoverAtOrBefore(resetsAt: number, ms: number, periodMs: number): number {
  return resetsAt - Math.ceil((resetsAt - ms) / periodMs) * periodMs
}

/**
 * The reset an account's own schedules follow, in epoch ms: the reset of its
 * longest unscoped window of a day or longer (the first of equals), or null
 * when it has none. A scoped window meters one model family (docs/providers.md
 * § Routing module "Quota scopes"), so it never speaks for the whole account.
 */
export function accountReset(windows: readonly UsageWindow[]): number | null {
  let best: { at: number; seconds: number } | null = null
  for (const window of windows) {
    const seconds = window.window_seconds ?? 0
    const at = windowReset(window)
    if (window.scope || seconds < DAY_MS / 1000 || at === null) continue
    if (!best || seconds > best.seconds) best = { at, seconds }
  }
  return best?.at ?? null
}
