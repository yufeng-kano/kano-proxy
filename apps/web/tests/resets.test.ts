import { describe, expect, it } from "vitest"
import { accountReset, DAY_MS, turnoverAtOrBefore } from "@/services/resets"
import type { UsageWindow } from "@/types"

// The account reset the pace mark and an edition's limit schedules both follow.

const HOUR = 3_600_000
// 02:11 in Taipei.
const reset = Date.UTC(2026, 11, 15, 18, 11)

describe("turnoverAtOrBefore", () => {
  it("steps whole periods from the reset, before it and after it", () => {
    expect(turnoverAtOrBefore(reset, reset, DAY_MS)).toBe(reset)
    expect(turnoverAtOrBefore(reset, reset - 1, DAY_MS)).toBe(reset - DAY_MS)
    expect(turnoverAtOrBefore(reset, reset - 9 * HOUR, DAY_MS)).toBe(reset - DAY_MS)
    expect(turnoverAtOrBefore(reset, reset - 3 * DAY_MS - HOUR, DAY_MS)).toBe(reset - 4 * DAY_MS)
    // A reset already past still names the turnovers after it.
    expect(turnoverAtOrBefore(reset, reset + 8 * DAY_MS, 7 * DAY_MS)).toBe(reset + 7 * DAY_MS)
  })
})

describe("accountReset", () => {
  const window = (overrides: Partial<UsageWindow>): UsageWindow => ({
    label: "Week",
    utilization: 40,
    resets_at: new Date(reset).toISOString(),
    window_seconds: 604_800,
    ...overrides,
  })

  it("is the reset of the account's longest unscoped window of a day or longer", () => {
    const fiveHour = window({ label: "5h", resets_at: new Date(reset - 20 * HOUR).toISOString(), window_seconds: 18_000 })
    const fable = window({ label: "Fable", resets_at: new Date(reset + HOUR).toISOString(), scope: "Fable" })
    const day = window({ label: "Day", resets_at: new Date(reset + 2 * HOUR).toISOString(), window_seconds: 86_400 })
    expect(accountReset([fiveHour, fable, day, window({})])).toBe(reset)
  })

  it("is null when no window speaks for the whole account", () => {
    expect(accountReset([])).toBeNull()
    // A week that has not started has no reset; Grok's week has no length; a scoped week meters one family.
    expect(accountReset([window({ resets_at: null })])).toBeNull()
    expect(accountReset([window({ window_seconds: null })])).toBeNull()
    expect(accountReset([window({ scope: "Gemini" })])).toBeNull()
    expect(accountReset([window({ label: "5h", window_seconds: 18_000 })])).toBeNull()
    expect(accountReset([window({ resets_at: "not a date" })])).toBeNull()
  })
})
