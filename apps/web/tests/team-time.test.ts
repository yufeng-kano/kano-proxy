import { expect, it } from "vitest"
import { defaultUtcOffset, inputTimestamp, localInput, nextDefaultReset, resetDate } from "../src/teams/time"
it("uses UTC+8 for Taiwan regardless of the process zone", () => {
  expect(defaultUtcOffset("Asia/Taipei", new Date(0))).toBe(480)
  const utc = Date.UTC(2026, 8, 13, 16)
  expect(localInput(utc, 480)).toBe("2026-09-14T00:00")
  expect(inputTimestamp("2026-09-14T00:00", 480)).toBe(utc)
  expect(resetDate(utc, 480)).toBe("2026-09-14 00:00 UTC+08:00")
})
it("picks the next local day/week/month and rejects impossible dates", () => {
  const sunday = Date.UTC(2026, 8, 13, 15, 30)
  expect(nextDefaultReset("weekly", 480, sunday)).toBe(Date.UTC(2026, 8, 13, 16))
  expect(nextDefaultReset("daily", 480, sunday)).toBe(Date.UTC(2026, 8, 13, 16))
  expect(nextDefaultReset("monthly", 480, sunday)).toBe(Date.UTC(2026, 8, 30, 16))
  expect(nextDefaultReset("total", 480, sunday)).toBeNull()
  expect(inputTimestamp("2026-02-30T12:00", 480)).toBeNull()
})
it("follows the account's own reset for daily and weekly rows", () => {
  const day = 86_400_000
  // The account resets Wednesday 02:11 UTC+8; it is Tuesday 17:11, nine hours before.
  const reset = Date.UTC(2026, 11, 15, 18, 11)
  const now = reset - 9 * 3_600_000
  expect(nextDefaultReset("weekly", 480, now, reset)).toBe(reset)
  expect(nextDefaultReset("daily", 480, now, reset)).toBe(reset)
  // A reset already past still sets the time: whole weeks or days on from it.
  const later = reset + 2 * day + 3_600_000
  expect(nextDefaultReset("weekly", 480, later, reset)).toBe(reset + 7 * day)
  expect(nextDefaultReset("daily", 480, later, reset)).toBe(reset + 3 * day)
  // The reset field holds whole minutes, so a turnover with seconds rounds up to the next minute.
  expect(nextDefaultReset("weekly", 480, now, reset + 40_000)).toBe(reset + 60_000)
  // A first reset is always in the future, so at the reset itself it is a whole period on.
  expect(nextDefaultReset("daily", 480, reset, reset)).toBe(reset + day)
  // Upstream has no monthly window: monthly keeps the first of the month, total has no reset.
  expect(nextDefaultReset("monthly", 480, now, reset)).toBe(Date.UTC(2026, 11, 31, 16))
  expect(nextDefaultReset("total", 480, now, reset)).toBeNull()
})
