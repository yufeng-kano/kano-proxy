import { expect, it, vi } from "vitest"
vi.mock("@/services/api", () => ({ request: vi.fn() }))
import { amountWords, limitSentence, limitsSummary, usageWords, resetWords, scopeWords } from "../src/teams/summary"
import type { TeamLimit, TeamLimitInput } from "../src/teams/client"

const names = {
  provider: (id: string) => (id === "claude-code" ? "Claude Code" : id),
  account: (id: string) => (id === "acc_1" ? "seat-A" : id),
  pool: (id: string) => (id === "u-me" ? "Your" : "Mina's"),
}

const limit = (scope: string, extra: Partial<TeamLimitInput> = {}): TeamLimitInput => ({
  scope,
  kind: "requests",
  interval: "monthly",
  ceiling: 10000,
  ...extra,
})

it("names every scope the server can store", () => {
  expect(scopeWords("pool:u-me", names)).toBe("Your pool")
  expect(scopeWords("pool:u-mina", names)).toBe("Mina's pool")
  expect(scopeWords("pool:u-mina/claude-code", names)).toBe("Mina's Claude Code")
  expect(scopeWords("account:acc_1", names)).toBe("seat-A")
  expect(scopeWords("model:acc_1/claude-sonnet-5", names)).toBe("seat-A · claude-sonnet-5")
})

it("falls back to the raw scope a build cannot parse", () => {
  expect(scopeWords("galaxy:acc_1", names)).toBe("galaxy:acc_1")
  // The pre-pool scopes no longer exist on the server.
  expect(scopeWords("team", names)).toBe("team")
  expect(scopeWords("pool:u-mina/claude-code/extra", names)).toBe("pool:u-mina/claude-code/extra")
})

it("writes an amount in the unit its kind counts", () => {
  expect(amountWords("requests", 10000)).toBe("10,000 requests")
  expect(amountWords("requests", 1)).toBe("1 request")
  expect(amountWords("usd", 25)).toBe("$25.00")
})

it("reads a whole row back as one sentence", () => {
  expect(limitSentence(limit("model:acc_1/claude-sonnet-5", { interval: "weekly", ceiling: 500 }), names)).toBe(
    "seat-A · claude-sonnet-5: 500 requests per week",
  )
  expect(limitSentence(limit("pool:u-me", { kind: "usd", ceiling: 25 }), names)).toBe("Your pool: $25.00 per month")
})

it("summarises a member's limits: the one row as used / ceiling (an overshoot too), or a count", () => {
  const stored = (scope: string, extra: Partial<TeamLimit> = {}) => ({ ...limit(scope), used: 0, ...extra }) as TeamLimit
  expect(limitsSummary([stored("pool:u-me", { kind: "usd", ceiling: 25, used: 30 })], names)).toBe("Your pool: $30.00 / $25.00 per month")
  expect(limitsSummary([stored("pool:u-me"), stored("account:acc_1"), stored("pool:u-me/claude-code")], names)).toBe("3 limits")
})

it("reads an unlimited row without an amount, a window or a reset", () => {
  const row = { ...limit("account:acc_1", { kind: "unlimited", interval: "total", ceiling: 0 }), used: 0 }
  expect(limitSentence(row, names)).toBe("seat-A: unlimited")
  // The single-row summary must not dress it up as "0 / 0 in total".
  expect(limitsSummary([row as TeamLimit], names)).toBe("seat-A: unlimited")
  expect(usageWords({ kind: "unlimited", used: 0, ceiling: 0 })).toBe("Sees the account's own usage limits")
  expect(resetWords({ ...row, nextResetAt: null })).toBe("")
})
