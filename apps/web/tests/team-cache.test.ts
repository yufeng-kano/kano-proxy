import { describe, expect, it } from "vitest"
import { clearTeamCache, readTeamCache, writeTeamCache } from "../src/teams/cache"
import type { TeamState } from "../src/teams/client"

const limit = { id: "lim_1", scope: "pool:u1", kind: "requests", interval: "monthly", ceiling: 100, used: 4, revision: 0, resetAt: null, nextResetAt: 1000, utcOffsetMinutes: 0 } as const
const fixture: TeamState = {
  team: { id: "team_1", name: "Fixture", role: "owner" },
  owner: { userId: "u1", email: "owner@example.test", name: "Owner" },
  shares: [{ accountId: "acc_1", provider: "claude-code", kind: "account", label: "work@example.test", sharedBy: { userId: "u1", label: "Owner" }, mine: true, status: "active", statusResetAt: null, on: true, offSince: null, access: "restricted", caps: [{ ...limit, id: "cap_1", scope: "share:acc_1" }], limitCount: 0, shadowedFor: [] }],
  limits: [],
  members: [{ userId: "u1", email: "owner@example.test", name: null, role: "owner", limits: [limit] }],
  invites: [{ id: "inv_1", email: "new@example.test", expiresAt: 2 }],
  invitations: [],
}
/** What a caller with no team gets: nothing but the invitations addressed to them. */
const invited: TeamState = {
  team: null,
  owner: null,
  shares: [],
  limits: [],
  members: [],
  invites: [],
  invitations: [{ id: "inv_2", teamName: "Fixture", ownerLabel: "owner@example.test", createdAt: 3 }],
}
const empty: TeamState = { team: null, owner: null, shares: [], limits: [], members: [], invites: [], invitations: [] }

function memory() {
  const data = new Map<string, string>()
  return { getItem: (key: string) => data.get(key) ?? null, setItem: (key: string, value: string) => { data.set(key, value) }, removeItem: (key: string) => { data.delete(key) } }
}

describe("user-scoped team cache", () => {
  it("preserves stale data for first paint and clears it on logout", () => {
    const store = memory()
    writeTeamCache(store, "a", fixture, 1)
    expect(readTeamCache(store, "a")).toEqual({ v: 3, savedAt: 1, data: fixture })
    expect(readTeamCache(store, "b")).toBeNull()
    clearTeamCache(store, "a")
    expect(readTeamCache(store, "a")).toBeNull()
  })

  it("caches the no-team state, invitations and all", () => {
    const store = memory()
    writeTeamCache(store, "a", empty, 5)
    expect(readTeamCache(store, "a")?.data).toEqual(empty)
    writeTeamCache(store, "a", invited, 6)
    expect(readTeamCache(store, "a")?.data).toEqual(invited)
  })

  it("rejects malformed or incompatible cached state", () => {
    const store = memory()
    const blobs = [
      "broken",
      // The envelopes before shares carried their switch and their access, and a payload missing every branch but the team.
      JSON.stringify({ v: 1, savedAt: 1, data: fixture }),
      JSON.stringify({ v: 2, savedAt: 1, data: fixture }),
      // A share without its access, or with one the server never sends.
      JSON.stringify({ v: 3, savedAt: 1, data: { ...fixture, shares: [{ ...fixture.shares[0], access: undefined }] } }),
      JSON.stringify({ v: 3, savedAt: 1, data: { ...fixture, shares: [{ ...fixture.shares[0], access: "everyone" }] } }),
      JSON.stringify({ v: 3, savedAt: 1, data: { team: null } }),
      JSON.stringify({ v: 3, savedAt: 1, data: { ...fixture, team: { ...fixture.team, role: "admin" } } }),
      JSON.stringify({ v: 3, savedAt: 1, data: { ...fixture, shares: [{ accountId: "acc_1", provider: "claude-code" }] } }),
      // No sharer or status, which the pool renders on every row.
      JSON.stringify({ v: 3, savedAt: 1, data: { ...fixture, shares: [{ accountId: "acc_1", provider: "claude-code", label: "work@example.test", sharedAt: 2 }] } }),
      JSON.stringify({ v: 3, savedAt: 1, data: { ...fixture, shares: [{ ...fixture.shares[0], status: "paused" }] } }),
      // A share without its switch state, or with an off time the server never sends.
      JSON.stringify({ v: 3, savedAt: 1, data: { ...fixture, shares: [{ ...fixture.shares[0], on: undefined }] } }),
      JSON.stringify({ v: 3, savedAt: 1, data: { ...fixture, shares: [{ ...fixture.shares[0], on: false, offSince: "yesterday" }] } }),
      JSON.stringify({ v: 3, savedAt: 1, data: { ...fixture, members: [{ ...fixture.members[0], limits: [{ ...limit, kind: "tokens" }] }] } }),
      JSON.stringify({ v: 3, savedAt: 1, data: { ...fixture, members: [{ ...fixture.members[0], limits: [{ ...limit, interval: "hourly" }] }] } }),
      // A row the server never sends without its window computation.
      JSON.stringify({ v: 3, savedAt: 1, data: { ...fixture, members: [{ ...fixture.members[0], limits: [{ id: "lim_1", scope: "pool:u1", kind: "usd", interval: "total", ceiling: 1 }] }] } }),
      // No invitations list: the no-team view would read it as "no
      // invitations" and hide what the account was invited to.
      JSON.stringify({ v: 3, savedAt: 1, data: { team: null, owner: null, shares: [], limits: [], members: [], invites: [] } }),
      // An invitation the list cannot render: no team to name, no owner to credit.
      JSON.stringify({ v: 3, savedAt: 1, data: { ...invited, invitations: [{ id: "inv_2", createdAt: 3 }] } }),
      JSON.stringify({ v: 3, savedAt: 1, data: { ...invited, invitations: [{ ...invited.invitations[0], createdAt: -1 }] } }),
    ]
    for (const blob of blobs) {
      store.setItem("kano-proxy-cloud:team:a", blob)
      expect(readTeamCache(store, "a")).toBeNull()
    }
  })

  it("tolerates unavailable browser storage", () => {
    const store = { getItem() { throw new Error("blocked") }, setItem() { throw new Error("blocked") }, removeItem() { throw new Error("blocked") } }
    expect(readTeamCache(store, "a")).toBeNull()
    expect(() => writeTeamCache(store, "a", fixture)).not.toThrow()
    expect(() => clearTeamCache(store, "a")).not.toThrow()
  })
})
