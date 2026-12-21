import { beforeEach, expect, it, vi } from "vitest"
const { request } = vi.hoisted(() => ({ request: vi.fn() }))
// The real `accountReset` (services/resets.ts): the account's reset is the core's, never a copy of it.
vi.mock("@/services/api", async importOriginal => ({ ...(await importOriginal<object>()), request }))
import { shareReset, type TeamShare } from "../src/teams/client"

// docs/teams.md § Web: a limit or cap on one account starts on that account's reset.

const share = (overrides: Partial<TeamShare> = {}): TeamShare => ({
  accountId: "acc_ultra",
  provider: "claude-code",
  kind: "account",
  label: "Ultra",
  sharedBy: { userId: "u-me", label: "Me" },
  mine: true,
  on: true,
  offSince: null,
  access: "restricted",
  status: "active",
  caps: [],
  ...overrides,
})

const week = { label: "Week", utilization: 77, resets_at: "2026-12-15T18:11:00Z", window_seconds: 604_800 }
const fable = { label: "Fable", utilization: 25, resets_at: "2026-12-16T03:00:00Z", window_seconds: 604_800, scope: "Fable" }

beforeEach(() => request.mockReset())

it("reads the account's reset from the caller's own account rows", async () => {
  request.mockResolvedValue({
    accounts: [
      { id: "acc_other", label: "Team", usage: { windows: [{ ...week, resets_at: "2026-12-20T00:00:00Z" }] } },
      { id: "acc_ultra", label: "Ultra", usage: { windows: [{ label: "5h", utilization: 10, resets_at: "2026-12-15T12:00:00Z", window_seconds: 18_000 }, fable, week] } },
    ],
  })
  expect(await shareReset(share())).toBe(Date.parse(week.resets_at))
  expect(request).toHaveBeenCalledWith("/api/providers/claude-code/accounts")
})

it("has none for an endpoint, a CLI provider, someone else's share or a row without usage", async () => {
  expect(await shareReset(share({ kind: "endpoint", provider: "my-gateway" }))).toBeNull()
  expect(await shareReset(share({ kind: "cli", provider: "my-box" }))).toBeNull()
  expect(await shareReset(share({ mine: false }))).toBeNull()
  expect(request).not.toHaveBeenCalled()
  request.mockResolvedValue({ accounts: [{ id: "acc_ultra", label: "Ultra", usage: null }] })
  expect(await shareReset(share())).toBeNull()
})

it("falls back when the read fails", async () => {
  request.mockRejectedValueOnce(new Error("offline"))
  expect(await shareReset(share())).toBeNull()
})
