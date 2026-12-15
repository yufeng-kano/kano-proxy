import { describe, expect, it } from "vitest"
import { PACE_DEFAULTS, pacePercent, parsePace, type PaceSettings } from "@/services/pace"
import type { UsageWindow } from "@/types"

// docs/admin-ui.md § Providers page, "A pace mark on windows of a day or
// longer": where even use of a window would stand at the end of today, with
// the day start and the Weekdays choice from Settings › General › Usage pace.
//
// Dates are built in local time, in December, so the sums hold in any time
// zone without crossing a daylight-saving change.

const WEEK = 604_800
const local = (day: number, hour: number, minute = 0) => new Date(2026, 11, day, hour, minute)

// Thursday 3 December 10:00 to Thursday 10 December 10:00, local time.
const week = (overrides: Partial<UsageWindow> = {}): UsageWindow => ({
  label: "Week",
  utilization: 40,
  resets_at: local(10, 10).toISOString(),
  window_seconds: WEEK,
  ...overrides,
})

const settings = (overrides: Partial<PaceSettings> = {}): PaceSettings => ({ ...PACE_DEFAULTS, ...overrides })
// Calendar days, from local midnight to midnight.
const midnight = settings({ dayStart: 0 })

describe("pacePercent", () => {
  it("is the share of the window elapsed by the end of today", () => {
    // Sunday 15:00: today ends Monday 00:00, 86 of the window's 168 hours in.
    expect(pacePercent(week(), midnight, local(6, 15))).toBeCloseTo((86 / 168) * 100)
  })

  it("holds still through a day and reaches 100 on the window's last day", () => {
    expect(pacePercent(week(), midnight, local(6, 0, 1))).toBeCloseTo(pacePercent(week(), midnight, local(6, 23, 59))!)
    expect(pacePercent(week(), midnight, local(10, 8))).toBe(100)
  })

  it("by default starts each day at the window's own reset time, so the last 24 hours read 100", () => {
    // The week resets Thursday 10:00: its days run 10:00 to 10:00, a seventh each.
    expect(pacePercent(week(), settings(), local(6, 15))).toBeCloseTo((4 / 7) * 100)
    expect(pacePercent(week(), settings(), local(7, 9, 59))).toBeCloseTo((4 / 7) * 100)
    expect(pacePercent(week(), settings(), local(9, 10))).toBe(100)
    // A week resetting at 02:11: midnight days leave the evening before short of 100 (it read 99%).
    const smallHours = week({ resets_at: local(16, 2, 11).toISOString() })
    expect(pacePercent(smallHours, midnight, local(15, 17, 11))).toBeLessThan(99.5)
    expect(pacePercent(smallHours, settings(), local(15, 17, 11))).toBe(100)
  })

  it("on Weekdays shares the window over Monday to Friday and stands still on the weekend", () => {
    // Counted: Thursday 14h, Friday, Monday, Tuesday, Wednesday 24h each, Thursday 10h = 120h.
    const weekdays = settings({ days: "weekdays", dayStart: 0 })
    expect(pacePercent(week(), weekdays, local(5, 15))).toBeCloseTo((38 / 120) * 100)
    expect(pacePercent(week(), weekdays, local(6, 15))).toBeCloseTo((38 / 120) * 100)
    expect(pacePercent(week(), weekdays, local(7, 9))).toBeCloseTo((62 / 120) * 100)
  })

  it("names a day by the date that holds most of it", () => {
    // 04:00 starts: Saturday 02:00 is still Friday's day, which ends Saturday 04:00.
    // Counted: Thursday 04:00 day from 10:00 (18h), Friday, Monday, Tuesday, Wednesday (24h each),
    // and Thursday's own day up to 10:00 (6h) = 120h; 42h of it by the end of "today".
    const late = settings({ days: "weekdays", dayStart: 4 })
    expect(pacePercent(week(), late, local(5, 2))).toBeCloseTo((42 / 120) * 100)
    // Every day with a 04:00 start: Saturday 02:00 → today ends Saturday 04:00, 42h in.
    expect(pacePercent(week(), settings({ dayStart: 4 }), local(5, 2))).toBeCloseTo((42 / 168) * 100)
    // 23:00 starts: the day from Friday 23:00 is Saturday's, so it does not count on Weekdays.
    // Counted: Thursday from 10:00 (13h), Friday, Monday, Tuesday, Wednesday (24h each),
    // Thursday's day up to 10:00 (11h) = 120h; Saturday noon is still 37h in.
    expect(pacePercent(week(), settings({ days: "weekdays", dayStart: 23 }), local(5, 12))).toBeCloseTo((37 / 120) * 100)
    // Noon starts split evenly and keep their start date: Friday noon to Saturday noon is Friday.
    // Counted: Wednesday's day from 10:00 (2h), Thursday, Friday, Monday, Tuesday (24h each), and
    // Wednesday's day up to Thursday 10:00 (22h) = 120h; 50h of it by Saturday 12:00.
    expect(pacePercent(week(), settings({ days: "weekdays", dayStart: 12 }), local(5, 11))).toBeCloseTo((50 / 120) * 100)
  })

  it("draws no mark where the window cannot carry one", () => {
    const now = local(6, 15)
    expect(pacePercent(week(), settings({ show: false }), now)).toBeNull()
    expect(pacePercent(week({ label: "5h", window_seconds: 18_000 }), settings(), now)).toBeNull()
    expect(pacePercent(week({ window_seconds: undefined }), settings(), now)).toBeNull()
    expect(pacePercent(week({ window_seconds: null }), settings(), now)).toBeNull()
    expect(pacePercent(week({ resets_at: null }), settings(), now)).toBeNull()
    expect(pacePercent(week({ resets_at: "not a date" }), settings(), now)).toBeNull()
    // A stale snapshot whose reset has passed says nothing about this window.
    expect(pacePercent(week(), settings(), local(10, 11))).toBeNull()
    // A one-day window that falls on a Saturday has no weekday to share it over.
    const saturday = week({ resets_at: local(13, 0).toISOString(), window_seconds: 86_400 })
    expect(pacePercent(saturday, settings({ days: "weekdays" }), local(12, 9))).toBeNull()
    expect(pacePercent(saturday, settings(), local(12, 9))).toBe(100)
  })
})

describe("pacePercent across a daylight-saving change", () => {
  it("ends today at the chosen hour even when the change skips it", () => {
    const zone = process.env.TZ
    process.env.TZ = "America/New_York"
    try {
      // 14 March 2027: 02:00 does not exist in New York, so that day starts at 03:00, but
      // the next one starts at 02:00 again. The window resets 18 March 02:00, 168 real hours
      // long, and today ends 15 March 02:00: 72 hours before the reset, so 96 of 168 are in.
      const window = week({ resets_at: new Date(2027, 2, 18, 2).toISOString() })
      const now = new Date(2027, 2, 14, 12)
      expect(pacePercent(window, settings({ dayStart: 2 }), now)).toBeCloseTo((96 / 168) * 100)
    } finally {
      if (zone === undefined) delete process.env.TZ
      else process.env.TZ = zone
    }
  })
})

describe("parsePace", () => {
  it("falls back to the defaults on anything unreadable", () => {
    expect(parsePace(null)).toEqual(PACE_DEFAULTS)
    expect(parsePace("not json")).toEqual(PACE_DEFAULTS)
    expect(parsePace("[]")).toEqual({ ...PACE_DEFAULTS })
    expect(parsePace("42")).toEqual(PACE_DEFAULTS)
  })

  it("keeps each valid field and replaces only the bad ones", () => {
    expect(parsePace(JSON.stringify({ show: false, days: "weekdays", dayStart: 4 }))).toEqual({
      show: false,
      days: "weekdays",
      dayStart: 4,
    })
    expect(parsePace(JSON.stringify({ days: "weekdays", dayStart: "reset" }))).toEqual({ ...PACE_DEFAULTS, days: "weekdays" })
    expect(parsePace(JSON.stringify({ show: "no", days: "weekends", dayStart: 24 }))).toEqual(PACE_DEFAULTS)
    expect(parsePace(JSON.stringify({ show: false, dayStart: 2.5 }))).toEqual({ ...PACE_DEFAULTS, show: false })
  })

  it("starts a browser that stored the old fixed hour on Reset time", () => {
    expect(parsePace(JSON.stringify({ show: true, days: "all", dayStartHour: 3 })).dayStart).toBe("reset")
  })
})
