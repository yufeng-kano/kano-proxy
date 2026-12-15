/**
 * An account's reset time: the one source for every schedule that follows it,
 * the pace mark's days (services/pace.ts, docs/admin-ui.md § Providers page)
 * and an edition's limit schedules (exported through core.ts).
 *
 * Upstream reports each usage window's next reset as `resets_at`. A schedule
 * that follows it turns over there and every whole period before and after it.
 */
import type { UsageWindow } from "@/types"

export const DAY_MS = 86_400_000

/** The last turnover at or before `ms` of a schedule that turns over at `resetsAt` and every `periodMs` around it. */
export function turnoverAtOrBefore(resetsAt: number, ms: number, periodMs: number): number {
  return resetsAt - Math.ceil((resetsAt - ms) / periodMs) * periodMs
}

/**
 * The reset an account's own schedules follow, in epoch ms: `resets_at` of its
 * longest unscoped window of a day or longer (the first of equals), or null
 * when it has none. A scoped window meters one model family (docs/providers.md
 * § Routing module "Quota scopes"), so it never speaks for the whole account.
 */
export function accountReset(windows: readonly UsageWindow[]): number | null {
  let best: { at: number; seconds: number } | null = null
  for (const window of windows) {
    const seconds = window.window_seconds ?? 0
    const at = window.resets_at ? Date.parse(window.resets_at) : NaN
    if (window.scope || seconds < DAY_MS / 1000 || Number.isNaN(at)) continue
    if (!best || seconds > best.seconds) best = { at, seconds }
  }
  return best?.at ?? null
}
