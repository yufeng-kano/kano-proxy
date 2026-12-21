import { afterEach, expect, it, vi } from "vitest"
import type { TeamState } from "../src/teams/client"
import { readTeamCache, writeTeamCache } from "../src/teams/cache"

const { request } = vi.hoisted(() => ({ request: vi.fn() }))
vi.mock("@/services/api", () => ({ request }))
import { useTeam } from "../src/teams/state"

afterEach(() => {
  useTeam().setUserId(null)
  vi.unstubAllGlobals()
  request.mockReset()
})

function memory() {
  const values = new Map<string, string>()
  return {
    values,
    storage: {
      getItem: (key: string) => values.get(key) ?? null,
      setItem: (key: string, value: string) => { values.set(key, value) },
      removeItem: (key: string) => { values.delete(key) },
    },
  }
}

/** What the member branch of `GET /api/team` sends, once the client fills the gaps. */
const second: TeamState = {
  team: { id: "team_2", name: "Second", createdAt: 2, role: "member" },
  owner: { userId: "u1", email: "owner@example.test", name: null },
  shares: [],
  limits: [],
  members: [],
  invites: [],
  invitations: [],
}

it("discards a previous user's delayed response and clears cache on logout", async () => {
  const { values, storage } = memory()
  vi.stubGlobal("localStorage", storage)
  let resolveFirst!: (value: Partial<TeamState>) => void
  request.mockImplementationOnce(() => new Promise(resolve => { resolveFirst = resolve }))
  request.mockResolvedValueOnce(second)

  const state = useTeam()
  state.setUserId("first")
  const stale = state.load()
  state.setUserId("second")
  await state.load()
  resolveFirst({ team: { id: "team_1", name: "First", createdAt: 1, role: "owner" } })
  await stale

  expect(state.data.value).toEqual(second)
  expect(readTeamCache(storage, "first")).toBeNull()
  expect(readTeamCache(storage, "second")?.data).toEqual(second)

  state.setUserId(null)
  expect(state.data.value).toBeNull()
  expect(values.size).toBe(0)
})

it("paints the cached team first and keeps the stale copy when a refresh fails", async () => {
  const { storage } = memory()
  vi.stubGlobal("localStorage", storage)
  writeTeamCache(storage, "first", second, Date.now())

  const state = useTeam()
  state.setUserId("first")
  expect(state.data.value).toEqual(second)

  // Inside the two-minute TTL a mount costs no request.
  await state.load()
  expect(request).not.toHaveBeenCalled()

  request.mockRejectedValueOnce(new Error("network down"))
  await state.load(true)
  expect(state.error.value).toBe("network down")
  expect(state.data.value).toEqual(second)
})

it("fills the branch the server omits, so the page reads one shape", async () => {
  vi.stubGlobal("localStorage", memory().storage)
  request.mockResolvedValueOnce({ team: { id: "team_3", name: "Third", createdAt: 3, role: "owner" } })

  const state = useTeam()
  state.setUserId("third")
  await state.load()

  expect(state.data.value).toEqual({
    team: { id: "team_3", name: "Third", createdAt: 3, role: "owner" },
    owner: null, shares: [], limits: [], members: [], invites: [], invitations: [],
  })
})

/** The owner's own share, before and after its switch goes off. */
const onShare = { accountId: "acc_1", provider: "codex", kind: "account", label: "Seat", sharedBy: { userId: "u1", label: "Owner" }, mine: true, status: "active", statusResetAt: null, on: true, offSince: null, access: "restricted", caps: [], limitCount: 0, shadowedFor: [] } as const
const offShare = { ...onShare, status: "sharing_off", on: false, offSince: 5 } as const
const owned: TeamState = { ...second, team: { id: "team_1", name: "First", role: "owner" }, shares: [onShare] }

it("applies the switch's answer to the view only and drops a read that began before it", async () => {
  const { storage } = memory()
  vi.stubGlobal("localStorage", storage)
  writeTeamCache(storage, "first", owned, Date.now())
  const state = useTeam()
  state.setUserId("first")

  const answers: ((value: unknown) => void)[] = []
  request.mockImplementation(() => new Promise(resolve => { answers.push(resolve) }))
  const early = state.load(true)
  const write = state.setSharing("acc_1", "Seat", false)
  expect(state.switching).toEqual({ acc_1: false })
  // A second flip while the first is out is ignored.
  expect(await state.setSharing("acc_1", "Seat", true)).toBe("")
  expect(request).toHaveBeenCalledTimes(2)

  answers[1]!({ share: offShare })
  expect(await write).toBe("")
  expect(state.switching).toEqual({})
  expect(state.data.value?.shares).toEqual([offShare])
  expect(readTeamCache(storage, "first")?.data.shares).toEqual([onShare])

  // The read from before the write lands late and cannot flip the switch back.
  answers[0]!(owned)
  await early
  expect(state.data.value?.shares).toEqual([offShare])
  expect(state.loading.value).toBe(true)

  // The read that began after the write is whole, so it alone reaches the cache.
  expect(request).toHaveBeenCalledTimes(3)
  answers[2]!({ ...owned, shares: [offShare] })
  await state.load()
  expect(state.loading.value).toBe(false)
  expect(readTeamCache(storage, "first")?.data.shares).toEqual([offShare])
})

it("leaves a failed write's line on its row and hands a removed share to the caller", async () => {
  vi.stubGlobal("localStorage", memory().storage)
  const state = useTeam()
  state.setUserId("first")

  request.mockRejectedValueOnce(new Error("network down"))
  request.mockResolvedValueOnce(owned)
  expect(await state.setSharing("acc_1", "Seat", false)).toBe("")
  expect(state.switchFailures).toEqual({ acc_1: "Couldn't turn sharing off. Try again." })
  await state.load()
  expect(state.data.value?.shares).toEqual([onShare])

  request.mockRejectedValueOnce(Object.assign(new Error("Not shared with your team"), { status: 404 }))
  request.mockResolvedValueOnce({ ...owned, shares: [] })
  expect(await state.setSharing("acc_1", "Seat", true)).toBe("Seat is no longer shared with the team.")
  expect(state.switchFailures).toEqual({})
  await state.load()
  expect(state.data.value?.shares).toEqual([])
})
