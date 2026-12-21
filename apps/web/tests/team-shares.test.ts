import { beforeEach, describe, expect, it, vi } from "vitest"
const { request } = vi.hoisted(() => ({ request: vi.fn() }))
vi.mock("@/services/api", () => ({ request }))
import { ShareConflictError, fetchUsage, setShares, shareConflicts, type TeamLimit, type TeamMember, type TeamShare, type TeamUsage } from "../src/teams/client"
import {
  accessFor,
  canRemove,
  canSeeUsage,
  capPercent,
  capWords,
  coversShare,
  dropsWords,
  memberActions,
  namesOffShare,
  rangeSince,
  poolRows,
  sharesBy,
  showsSharesOf,
  sortShares,
  statusView,
  usageByAccount,
  usageByMember,
  whoUsed,
} from "../src/teams/shares"

const limit = (id: string, scope: string, extra: Partial<TeamLimit> = {}): TeamLimit => ({ id, scope, kind: "usd", interval: "weekly", ceiling: 20, used: 1.45, ...extra })
const share = (accountId: string, extra: Partial<TeamShare> = {}): TeamShare => ({
  accountId,
  provider: "claude-code",
  kind: "account",
  label: accountId,
  sharedBy: { userId: "u-owner", label: "Owner" },
  mine: false,
  status: "active",
  on: true,
  offSince: null,
  access: "restricted",
  caps: [],
  ...extra,
})
const member = (userId: string, limits: TeamLimit[], role: "owner" | "member" = "member"): TeamMember => ({ userId, email: `${userId}@example.test`, name: userId, role, limits })

// Braces: a function returned from beforeEach is run as its teardown, and mockReset returns the mock.
beforeEach(() => { request.mockReset() })

describe("status", () => {
  it("gives every state but active a reason, with the reset when the server knows it", () => {
    expect(statusView(share("a"))).toEqual({ tone: "ok", label: "Active", reason: "" })
    expect(statusView(share("a", { status: "cap_reached", statusResetAt: Date.UTC(2026, 10, 15, 16) }), 480)).toEqual({ tone: "warn", label: "Cap reached", reason: "Team cap resets Nov 16, 00:00" })
    expect(statusView(share("a", { status: "cap_reached", statusResetAt: null })).reason).toBe("The team cap is used up")
    expect(statusView(share("a", { status: "limit_reached" })).reason).toBe("One of your limits is used up")
    // Only the team owner reads a teammate's Restricted share they hold no row on.
    expect(statusView(share("a", { status: "no_access" })).reason).toBe("Restricted. Owner hasn't given you a limit on it.")
    // Both slug states read Unavailable; the reason is what tells them apart.
    const shadowed = statusView(share("a", { status: "shadowed", provider: "openrouter" }))
    const taken = statusView(share("a", { status: "prefix_taken", provider: "openrouter" }))
    expect([shadowed.label, taken.label]).toEqual(["Unavailable", "Unavailable"])
    expect(shadowed.reason).toBe("You already have a provider called openrouter")
    // Two shares holding one slug both stop resolving, so the reason crowns neither.
    expect(taken.reason).toBe("Another shared endpoint uses the prefix openrouter. Neither works until one is renamed or withdrawn.")
  })

  it("names a share its sharer turned off as Sharing off, with who and since when", () => {
    const off = statusView(share("a", { status: "sharing_off", on: false, offSince: Date.UTC(2026, 10, 25, 1, 30), sharedBy: { userId: "u-jo", label: "Jo" } }), 480)
    expect(off).toEqual({ tone: "off", label: "Sharing off", reason: "Jo turned it off on Nov 25, 09:30." })
  })

  it("reads a cap as used / ceiling with its window, and clamps its meter", () => {
    expect(capWords(limit("c", "share:a"))).toBe("Cap $1.45 / $20.00 per week")
    expect(capWords(limit("c", "share:a", { kind: "requests", interval: "daily", ceiling: 500, used: 12 }))).toBe("Cap 12 requests / 500 requests per day")
    expect(capPercent({ used: 30, ceiling: 20 })).toBe(100)
    expect(capPercent({ used: 0, ceiling: 0 })).toBe(0)
  })
})

describe("members with access", () => {
  const endpoint = share("ep", { kind: "endpoint", provider: "claude-code", sharedBy: { userId: "u-jo", label: "Jo" } })

  it("covers a share by its sharer's pool, a builtin provider in it, the account or a model, never by cap", () => {
    const seat = share("seat")
    expect(coversShare("pool:u-owner", seat)).toBe(true)
    expect(coversShare("pool:u-owner/claude-code", seat)).toBe(true)
    expect(coversShare("pool:u-owner/codex", seat)).toBe(false)
    expect(coversShare("account:seat", seat)).toBe(true)
    expect(coversShare("model:seat/claude-sonnet-5", seat)).toBe(true)
    expect(coversShare("share:seat", seat)).toBe(false)
    // Another sharer's pool reaches nothing here.
    expect(coversShare("pool:u-jo", seat)).toBe(false)
    expect(coversShare("pool:u-jo/claude-code", seat)).toBe(false)
    // An endpoint's slug is never a provider scope, even when it spells a builtin id.
    expect(coversShare("pool:u-jo/claude-code", endpoint)).toBe(false)
    expect(coversShare("pool:u-jo", endpoint)).toBe(true)
  })

  it("lists who a row in the sharer's pool covers, never the sharer", () => {
    const members = [
      member("u-owner", [], "owner"),
      member("u-ravi", [limit("r1", "account:ep"), limit("r2", "pool:u-jo/codex")]),
      member("u-jo", [limit("j1", "pool:u-jo")]),
    ]
    const access = accessFor({ ...endpoint, shadowedFor: ["u-ravi"] }, members)
    expect(access.map(entry => entry.member.userId)).toEqual(["u-ravi"])
    expect(access[0]!.limits.map(row => row.id)).toEqual(["r1"])
    expect(access[0]!.shadowed).toBe(true)
  })
})

describe("row actions", () => {
  it("lets the owner read and remove any share and a member only their own", () => {
    expect([canSeeUsage({ mine: false }, true), canSeeUsage({ mine: true }, false), canSeeUsage({ mine: false }, false)]).toEqual([true, true, false])
    expect([canRemove({ mine: true }, false), canRemove({ mine: false }, true), canRemove({ mine: false }, false)]).toEqual([true, true, false])
  })

  it("marks a limit that names an off share, and no wider scope", () => {
    const shares = [share("seat", { on: false, offSince: 1 }), share("other")]
    expect(namesOffShare("account:seat", shares)).toBe(true)
    expect(namesOffShare("model:seat/claude-sonnet-5", shares)).toBe(true)
    expect(namesOffShare("account:other", shares)).toBe(false)
    // A pool or provider row still covers the shares that are on.
    expect(namesOffShare("pool:u-owner", shares)).toBe(false)
    expect(namesOffShare("pool:u-owner/claude-code", shares)).toBe(false)
    expect(namesOffShare("account:gone", shares)).toBe(false)
  })

  it("says what goes with a withdrawn share, and nothing when that is unknown", () => {
    expect(dropsWords({ caps: [limit("c", "share:a")], limitCount: 1 })).toBe("its team cap and the 1 limit that names it")
    expect(dropsWords({ caps: [], limitCount: 3 })).toBe("the 3 limits that name it")
    expect(dropsWords({ caps: [], limitCount: null })).toBe("")
  })

  it("groups the pool by provider, then label", () => {
    const sorted = sortShares([share("b", { provider: "codex", label: "B" }), share("z", { label: "Z" }), share("a", { label: "A" })])
    expect(sorted.map(row => row.accountId)).toEqual(["a", "z", "b"])
  })

  it("lists the viewer's own shares first, then what they may use grouped by sharer, never an uncovered Restricted share", () => {
    const jo = { userId: "u-jo", label: "Jo" }
    const ann = { userId: "u-ann", label: "Ann" }
    const rows = poolRows(
      [
        share("jo-codex", { provider: "codex", sharedBy: jo, access: "public" }),
        share("ann-seat", { sharedBy: ann }),
        share("mine-b", { mine: true, provider: "codex", sharedBy: { userId: "u-me", label: "Me" } }),
        share("jo-seat", { sharedBy: jo }),
        share("ann-hidden", { provider: "codex", sharedBy: ann }),
        share("mine-a", { mine: true, sharedBy: { userId: "u-me", label: "Me" } }),
      ],
      [limit("l1", "pool:u-ann/claude-code"), limit("l2", "account:jo-seat"), limit("l3", "pool:u-me")],
    )
    expect(rows.map(row => row.accountId)).toEqual(["mine-a", "mine-b", "ann-seat", "jo-seat", "jo-codex"])
  })
})

describe("usage", () => {
  it("starts Today at local midnight and the other ranges a rolling window back", () => {
    const now = new Date(2026, 10, 15, 13, 45).getTime()
    expect(rangeSince("today", now)).toBe(new Date(2026, 10, 15, 0, 0).getTime())
    expect(rangeSince("week", now)).toBe(now - 7 * 86_400_000)
    expect(rangeSince("month", now)).toBe(now - 30 * 86_400_000)
  })

  const usage: TeamUsage = {
    rows: [
      { memberUserId: "u-ravi", memberEmail: "ravi@example.test", memberName: "Ravi", provider: "lab", accountId: "lab", model: "qwen", requests: 64, spend: 1.9 },
      { memberUserId: "u-jo", memberEmail: "jo@example.test", memberName: "Jo", provider: "lab", accountId: "lab", model: "qwen", requests: 44, spend: 1.25 },
      { memberUserId: "u-jo", memberEmail: "jo@example.test", memberName: "Jo", provider: "lab", accountId: "lab", model: "gpt-oss", requests: 7, spend: 0.2 },
      { memberUserId: "u-jo", memberEmail: "jo@example.test", memberName: "Jo", provider: "claude-code", accountId: "seat", model: "opus", requests: 1, spend: 5 },
    ],
    access: { lab: ["u-ravi", "u-owner", "u-jo"], seat: ["u-jo"] },
  }
  const members = [member("u-owner", [], "owner"), member("u-ravi", []), member("u-jo", [])]

  it("totals by member and by account, listing an unused share as zero", () => {
    const byMember = usageByMember(usage, members)
    expect(byMember.rows.map(row => [row.userId, row.requests])).toEqual([["u-jo", 52], ["u-ravi", 64]])
    expect(byMember.total.requests).toBe(116)
    expect(byMember.total.spend).toBeCloseTo(8.35)
    const byAccount = usageByAccount(usage, [share("lab"), share("seat"), share("idle")])
    expect(byAccount.map(row => [row.share.accountId, row.requests])).toEqual([["seat", 1], ["lab", 115], ["idle", 0]])
  })

  it("names everyone with access to the account, zero rows included, with their models and part of spend", () => {
    const { rows, total } = whoUsed(usage, "lab", members)
    expect(total).toEqual({ requests: 115, spend: expect.closeTo(3.35) })
    expect(rows.map(row => [row.userId, row.requests, row.share])).toEqual([["u-ravi", 64, 57], ["u-jo", 51, 43], ["u-owner", 0, 0]])
    expect(rows[1]!.models.map(model => model.model)).toEqual(["qwen", "gpt-oss"])
  })
})

describe("client", () => {
  it("sends the range as epoch ms and reads access per account", async () => {
    request.mockResolvedValue({ rows: [], access: { lab: ["u-ravi"] } })
    expect(await fetchUsage(1_700_000_000_000.7)).toEqual({ rows: [], access: { lab: ["u-ravi"] } })
    expect(request.mock.calls[0]![0]).toBe("/api/team/usage?since=1700000000000")
  })

  it("turns a refused share write into the endpoints and who holds their prefix", async () => {
    const refusal = Object.assign(new Error("Another member already shares that prefix"), {
      status: 409,
      body: { error: "Another member already shares that prefix", conflicts: [{ accountId: "acc-or", slug: "openrouter", sharedBy: { userId: "u-jo", label: "Jo" } }] },
    })
    request.mockImplementation(async () => { throw refusal })
    const error = await setShares(["acc-or"]).catch(e => e)
    expect(error).toBeInstanceOf(ShareConflictError)
    expect(error.conflicts).toEqual([{ accountId: "acc-or", slug: "openrouter", sharedBy: "Jo" }])
  })

  it("leaves any other failure as it was", async () => {
    const failure = Object.assign(new Error("A CLI provider cannot be shared"), { status: 400, body: { error: "A CLI provider cannot be shared" } })
    request.mockImplementation(async () => { throw failure })
    await expect(setShares(["cli"])).rejects.toBe(failure)
    expect(shareConflicts({ status: 409, body: { error: "Limits changed" } })).toBeNull()
  })
})

describe("Members tab permissions", () => {
  const owner = member("u-owner", [], "owner")
  const alice = member("u-alice", [])
  const bob = member("u-bob", [])
  const asOwner = { id: "u-owner", isOwner: true }
  const asAlice = { id: "u-alice", isOwner: false }

  it("gives the owner Edit on every row, but never Remove or Limits on their own", () => {
    expect(memberActions(owner, asOwner, 2, 2)).toEqual(["shares"])
    expect(memberActions(alice, asOwner, 1, 2)).toEqual(["limits", "shares", "remove"])
  })

  it("offers the owner a teammate's Shares only when that teammate shares something", () => {
    expect(memberActions(bob, asOwner, 0, 2)).toEqual(["limits", "remove"])
  })

  it("offers Limits only to a viewer with a pool to give from", () => {
    expect(memberActions(bob, asOwner, 0, 0)).toEqual(["remove"])
    expect(memberActions(bob, asAlice, 1, 0)).toEqual([])
  })

  it("lets a member give limits in their own pool to anyone else, and edit only their own shares", () => {
    expect(memberActions(alice, asAlice, 0, 0)).toEqual(["shares"])
    expect(memberActions(alice, asAlice, 2, 2)).toEqual(["shares"])
    expect(memberActions(owner, asAlice, 3, 2)).toEqual(["limits"])
    expect(memberActions(bob, asAlice, 1, 2)).toEqual(["limits"])
  })

  it("gives a signed-out viewer nothing, whatever the ids", () => {
    expect(memberActions(alice, { id: null, isOwner: false }, 1, 0)).toEqual([])
    expect(showsSharesOf(alice, { id: null, isOwner: false })).toBe(false)
  })

  it("shows a member only their own row's shares, and the owner everyone's", () => {
    expect([owner, alice, bob].map(m => showsSharesOf(m, asAlice))).toEqual([false, true, false])
    expect([owner, alice, bob].map(m => showsSharesOf(m, asOwner))).toEqual([true, true, true])
  })

  it("lists one member's shares in pool order and nobody else's", () => {
    const shares = [
      share("z", { provider: "codex", sharedBy: { userId: "u-alice", label: "Alice" } }),
      share("x", { sharedBy: { userId: "u-owner", label: "Owner" } }),
      share("a", { provider: "codex", sharedBy: { userId: "u-alice", label: "Alice" } }),
      share("b", { sharedBy: { userId: "u-alice", label: "Alice" } }),
    ]
    expect(sharesBy(shares, "u-alice").map(s => s.accountId)).toEqual(["b", "a", "z"])
  })
})
