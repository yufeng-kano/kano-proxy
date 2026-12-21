/** Fixed offsets are explicit in controls; Taiwan defaults to UTC+8. */
import { DAY_MS, turnoverAtOrBefore } from "@/services/resets"
import type { LimitInterval } from "./client"

export function defaultUtcOffset(zone = Intl.DateTimeFormat().resolvedOptions().timeZone, date = new Date()): number {
  return zone === "Asia/Taipei" ? 480 : -date.getTimezoneOffset()
}
export function offsetLabel(minutes: number): string {
  const abs = Math.abs(minutes)
  return `UTC${minutes >= 0 ? "+" : "−"}${String(Math.floor(abs / 60)).padStart(2, "0")}:${String(abs % 60).padStart(2, "0")}`
}
export function localInput(timestamp: number, offset: number): string {
  return new Date(timestamp + offset * 60_000).toISOString().slice(0, 16)
}
export function inputTimestamp(value: string, offset: number): number | null {
  if (!/^\d{4}-\d{2}-\d{2}T\d{2}:\d{2}$/.test(value)) return null
  const timestamp = Date.parse(value + ":00.000Z")
  if (!Number.isFinite(timestamp) || new Date(timestamp).toISOString().slice(0, 16) !== value) return null
  return timestamp - offset * 60_000
}
/**
 * A new row's first reset. A row on one account follows that account's reset
 * (`accountReset`, docs/teams.md § Web): daily and weekly take its next daily
 * or weekly turnover, on the next whole minute. Monthly, and a row without
 * one, take the next local midnight, Monday or first of the month.
 */
export function nextDefaultReset(interval: LimitInterval, offset: number, now = Date.now(), accountReset: number | null = null): number | null {
  if (interval === "total") return null
  if (accountReset !== null && interval !== "monthly") {
    const period = interval === "weekly" ? 7 * DAY_MS : DAY_MS
    // The reset field holds whole minutes: round up, so the shown time is never before the turnover.
    return Math.ceil((turnoverAtOrBefore(accountReset, now, period) + period) / 60_000) * 60_000
  }
  const local = new Date(now + offset * 60_000)
  const year = local.getUTCFullYear(), month = local.getUTCMonth(), day = local.getUTCDate()
  return (interval === "monthly" ? Date.UTC(year, month + 1, 1)
    : Date.UTC(year, month, day + (interval === "weekly" ? 7 - (local.getUTCDay() + 6) % 7 : 1))) - offset * 60_000
}
export function resetDate(timestamp: number, offset = defaultUtcOffset()): string {
  return `${localInput(timestamp, offset).replace("T", " ")} ${offsetLabel(offset)}`
}
/** "Nov 16, 00:00" in the same fixed offset as the full reset captions; for a reason line. */
const shortFormat = new Intl.DateTimeFormat("en-US", { month: "short", day: "numeric", hour: "2-digit", minute: "2-digit", hourCycle: "h23", timeZone: "UTC" })
export function shortDate(timestamp: number, offset = defaultUtcOffset()): string {
  return shortFormat.format(timestamp + offset * 60_000)
}
