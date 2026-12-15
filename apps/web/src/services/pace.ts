/**
 * The usage pace mark (docs/admin-ui.md § Providers page) and its settings
 * (§ Settings dialog, *Usage pace*).
 *
 * Its own `localStorage` key, like the theme, so Settings' "Reset remembered
 * views" (which deletes `kano-proxy:prefs`) leaves it.
 */
import { ref } from "vue"
import type { UsageWindow } from "@/types"
import { DAY_MS, turnoverAtOrBefore, windowReset } from "./resets"

export type PaceDays = "all" | "weekdays"

export type PaceSettings = {
  show: boolean
  days: PaceDays
  /**
   * When a day begins: `"reset"` at each window's own reset and every 24 hours
   * before it, or a local hour (0–23) for every window. Named apart from the old
   * fixed-hour `dayStartHour`, so a browser that stored one starts on `"reset"`.
   */
  dayStart: "reset" | number
}

const PACE_KEY = "kano-proxy:pace"

export const PACE_DEFAULTS: PaceSettings = { show: true, days: "all", dayStart: "reset" }

/** Every field is validated on its own, so one bad value never discards the others. */
export function parsePace(raw: string | null): PaceSettings {
  let stored: unknown
  try {
    stored = raw == null ? null : JSON.parse(raw)
  } catch {
    stored = null
  }
  if (typeof stored !== "object" || stored === null) return { ...PACE_DEFAULTS }
  const { show, days, dayStart } = stored as Record<string, unknown>
  return {
    show: typeof show === "boolean" ? show : PACE_DEFAULTS.show,
    days: days === "all" || days === "weekdays" ? days : PACE_DEFAULTS.days,
    dayStart:
      dayStart === "reset" || (Number.isInteger(dayStart) && (dayStart as number) >= 0 && (dayStart as number) <= 23)
        ? (dayStart as "reset" | number)
        : PACE_DEFAULTS.dayStart,
  }
}

function readPace(): PaceSettings {
  try {
    return parsePace(localStorage.getItem(PACE_KEY))
  } catch {
    return { ...PACE_DEFAULTS }
  }
}

export const paceSettings = ref<PaceSettings>(typeof localStorage === "undefined" ? { ...PACE_DEFAULTS } : readPace())

// A choice made in another tab of this browser applies here too, as the theme's does.
if (typeof window !== "undefined") {
  window.addEventListener("storage", (event) => {
    if (event.key === PACE_KEY || event.key === null) paceSettings.value = readPace()
  })
}

export function setPace(patch: Partial<PaceSettings>) {
  paceSettings.value = { ...paceSettings.value, ...patch }
  try {
    localStorage.setItem(PACE_KEY, JSON.stringify(paceSettings.value))
  } catch {
    /* private mode: the choice still holds for this tab */
  }
}

/** The local `hour`:00 at or before `ms`. */
function hourAtOrBefore(ms: number, hour: number): number {
  const d = new Date(ms)
  d.setHours(hour, 0, 0, 0)
  if (d.getTime() > ms) {
    d.setDate(d.getDate() - 1)
    d.setHours(hour, 0, 0, 0)
  }
  return d.getTime()
}

/** The local `hour`:00 a day after `ms`; pinned again because a daylight-saving change can move it. */
function nextHour(ms: number, hour: number): number {
  const d = new Date(ms)
  d.setDate(d.getDate() + 1)
  d.setHours(hour, 0, 0, 0)
  return d.getTime()
}

/**
 * Where even use of the window would stand at the end of today, as a percent
 * (0–100), or null when the window gets no mark: the mark is off, the window
 * is shorter than a day, its length or reset is unknown, its reset has passed,
 * or (on Weekdays) it holds no weekday at all.
 *
 * The window runs from `resets_at − window_seconds` to `resets_at`. Each day
 * counts in full or not at all. With `dayStart: "reset"` the days are the 24
 * hours before each daily turnover of the window's own reset (`windowReset`,
 * services/resets.ts), so the last day ends exactly at the reset; with an hour
 * they run from that local hour to the next. A day is named by the date that
 * holds most of it, so with a 04:00 start the small hours of Saturday still
 * belong to Friday, and a day from Friday 23:00 is Saturday; a noon start splits
 * evenly and keeps the date it starts on. The share is the counted time up to
 * the end of today over the counted time in the whole window.
 */
export function pacePercent(bar: UsageWindow, settings: PaceSettings, now: Date): number | null {
  const seconds = bar.window_seconds
  const end = windowReset(bar)
  const nowMs = now.getTime()
  if (!settings.show || seconds == null || seconds < DAY_MS / 1000 || end === null || nowMs >= end) return null
  const start = end - seconds * 1000

  const dayStart = settings.dayStart
  const startOfDay = (ms: number) => (dayStart === "reset" ? turnoverAtOrBefore(end, ms, DAY_MS) : hourAtOrBefore(ms, dayStart))
  const nextDay = (from: number) => (dayStart === "reset" ? from + DAY_MS : nextHour(from, dayStart))
  const todayEnd = Math.min(nextDay(startOfDay(nowMs)), end)

  let counted = 0
  let total = 0
  for (let from = startOfDay(start); from < end; ) {
    const to = nextDay(from)
    // The millisecond before the midpoint, so an even split keeps the start date.
    const weekday = new Date((from + to) / 2 - 1).getDay()
    if (settings.days === "all" || (weekday !== 0 && weekday !== 6)) {
      const lo = Math.max(from, start)
      total += Math.max(0, Math.min(to, end) - lo)
      counted += Math.max(0, Math.min(to, todayEnd) - lo)
    }
    from = to
  }
  if (total <= 0) return null
  return Math.min(100, Math.max(0, (counted / total) * 100))
}
