import { expect, it, vi } from "vitest"
vi.mock("@/services/api", () => ({ request: vi.fn() }))
import { COVERS, coverHasTarget, limitDraft, normalizeUpstreamModel, pickerTargets, useLimitPicker } from "../src/teams/picker"

it("skips the target question for a whole-pool limit, which names the editor's own pool", () => {
  const picker = useLimitPicker("u-me")
  picker.chooseCover("pool")
  expect(picker.step.value).toBe("amount")
  expect(picker.scope.value).toEqual({ type: "pool", sharer: "u-me" })
  picker.back()
  expect(picker.step.value).toBe("cover")
})

it("asks for an account and then a model, and unwinds one answer at a time", () => {
  const picker = useLimitPicker("u-me")
  picker.chooseCover("model")
  expect(picker.step.value).toBe("target")

  picker.chooseAccount("acc_1")
  // Still the target question: a model scope needs both halves.
  expect(picker.step.value).toBe("target")
  expect(picker.scope.value).toBeNull()

  picker.chooseModel("claude-sonnet-5")
  expect(picker.step.value).toBe("amount")
  expect(picker.scope.value).toEqual({ type: "model", accountId: "acc_1", upstreamModel: "claude-sonnet-5" })

  picker.back()
  expect(picker.step.value).toBe("target")
  expect(picker.accountId.value).toBe("acc_1")
  expect(picker.model.value).toBe("")

  picker.back()
  expect(picker.accountId.value).toBe("")
  expect(picker.step.value).toBe("target")

  picker.back()
  expect(picker.step.value).toBe("cover")
})

it("drops the target picked under a cover the user changed", () => {
  const picker = useLimitPicker("u-me")
  picker.chooseCover("account")
  picker.chooseAccount("acc_1")
  picker.chooseCover("provider")
  expect(picker.accountId.value).toBe("")
  expect(picker.step.value).toBe("target")
  picker.chooseProvider("claude-code")
  expect(picker.scope.value).toEqual({ type: "poolProvider", sharer: "u-me", provider: "claude-code" })

  // Every target, not just the one the new cover would reuse.
  picker.chooseCover("model")
  picker.chooseAccount("acc_1")
  picker.chooseModel("claude-sonnet-5")
  picker.chooseCover("pool")
  expect(picker.provider.value).toBe("")
  expect(picker.accountId.value).toBe("")
  expect(picker.model.value).toBe("")
})

it("takes back the account a single-account limit was scoped to", () => {
  const picker = useLimitPicker("u-me")
  picker.chooseCover("account")
  picker.chooseAccount("acc_1")
  expect(picker.step.value).toBe("amount")

  picker.back()
  // Back into the account question, which must not be asked with the old
  // answer still held: it decides what the target step even shows.
  expect(picker.step.value).toBe("target")
  expect(picker.accountId.value).toBe("")
  expect(picker.scope.value).toBeNull()
})

it("takes back the provider a provider limit was scoped to", () => {
  const picker = useLimitPicker("u-me")
  picker.chooseCover("provider")
  picker.chooseProvider("codex")
  picker.back()
  expect(picker.step.value).toBe("target")
  expect(picker.provider.value).toBe("")
})

it("leaves no answer below the step it unwound to", () => {
  const picker = useLimitPicker("u-me")
  picker.chooseCover("model")
  picker.chooseAccount("acc_1")
  picker.chooseModel("claude-sonnet-5")
  picker.back()
  picker.back()
  picker.back()
  expect(picker.step.value).toBe("cover")
  expect(picker.provider.value).toBe("")
  expect(picker.accountId.value).toBe("")
  expect(picker.model.value).toBe("")
})

it("reduces a typed model id to the bare upstream model the server matches", () => {
  // The catalog spells ids `<provider>/<model>`; a scope stores the model alone.
  expect(normalizeUpstreamModel("codex/gpt-5", "codex")).toBe("gpt-5")
  expect(normalizeUpstreamModel("  gpt-5  ", "codex")).toBe("gpt-5")
  // Another provider's prefix is not this account's to strip.
  expect(normalizeUpstreamModel("claude-code/opus", "codex")).toBeNull()
  expect(normalizeUpstreamModel("codex/nested/gpt-5", "codex")).toBeNull()
  expect(normalizeUpstreamModel("codex/", "codex")).toBeNull()
  expect(normalizeUpstreamModel("   ", "codex")).toBeNull()
})

it("withholds the draft until the ceiling is one the server accepts", () => {
  const picker = useLimitPicker("u-me")
  picker.chooseCover("pool")
  expect(picker.draft.value).toBeNull()

  picker.ceiling.value = "abc"
  expect(picker.draft.value).toBeNull()

  picker.ceiling.value = "-1"
  expect(picker.draft.value).toBeNull()

  // A fresh row is spend per week; a fraction of a dollar is fine there.
  picker.ceiling.value = "1.5"
  expect(picker.draft.value).toEqual({ scope: "pool:u-me", kind: "usd", interval: "weekly", ceiling: 1.5 })

  // A requests ceiling counts whole attempts.
  picker.kind.value = "requests"
  expect(picker.draft.value).toBeNull()

  picker.kind.value = "requests"
  picker.interval.value = "weekly"
  picker.ceiling.value = "500"
  expect(picker.draft.value).toEqual({ scope: "pool:u-me", kind: "requests", interval: "weekly", ceiling: 500 })
})

it("offers only the whole pool while the editor shares nothing", () => {
  // What the operator hit: the three narrower covers led to an empty list.
  expect(COVERS.filter(cover => coverHasTarget(cover, []))).toEqual(["pool"])
  expect(COVERS.every(cover => coverHasTarget(cover, [{ accountId: "acc_1" }]))).toBe(true)
})

it("asks an unlimited row for nothing past its scope and stores it as a zero-ceiling total", () => {
  const picker = useLimitPicker("u-me")
  picker.chooseCover("account")
  picker.chooseAccount("acc_1")
  // A counted kind has no draft until a ceiling is typed; unlimited needs none.
  expect(picker.draft.value).toBeNull()
  picker.kind.value = "unlimited"
  expect(picker.draft.value).toEqual({ scope: "account:acc_1", kind: "unlimited", interval: "total", ceiling: 0 })
  // A half-typed ceiling left over from another kind never leaks into it.
  picker.ceiling.value = "12"
  picker.interval.value = "daily"
  expect(picker.draft.value).toEqual({ scope: "account:acc_1", kind: "unlimited", interval: "total", ceiling: 0 })
})

it("turns a kind change on a stored row into a replacement row, and keeps the id otherwise", () => {
  const stored = { id: "lim_1", revision: 4, scope: "pool:u-me/codex", kind: "usd", interval: "weekly", ceiling: 183 } as const
  const picker = useLimitPicker("u-me", stored)
  expect(picker.step.value).toBe("amount")
  expect(picker.draft.value).toMatchObject({ id: "lim_1", revision: 4, kind: "usd" })

  // The server refuses another kind under the same id, so the draft must not carry it.
  picker.kind.value = "requests"
  expect(picker.draft.value).toEqual({ scope: "pool:u-me/codex", kind: "requests", interval: "weekly", ceiling: 183 })

  // Back on the stored kind it is the same row again, usage and all.
  picker.kind.value = "usd"
  expect(picker.draft.value).toMatchObject({ id: "lim_1", revision: 4 })
})

it("edits an unlimited row into a counted kind from the fresh defaults, not its zero-ceiling total", () => {
  const picker = useLimitPicker("u-me", { id: "lim_2", revision: 1, scope: "pool:u-me", kind: "unlimited", interval: "total", ceiling: 0 })
  picker.kind.value = "usd"
  expect(picker.interval.value).toBe("weekly")
  expect(picker.draft.value).toBeNull()
  picker.ceiling.value = "25"
  expect(picker.draft.value).toEqual({ scope: "pool:u-me", kind: "usd", interval: "weekly", ceiling: 25 })
})

it("offers only the editor's own shares as targets, marking the ones the member shadows", () => {
  const base = { label: "x", status: "active" as const, caps: [] }
  const shares = [
    { ...base, mine: true, accountId: "seat", provider: "claude-code", kind: "account" as const, sharedBy: { userId: "u-me", label: "Me" } },
    { ...base, mine: false, accountId: "lab", provider: "lab", kind: "endpoint" as const, sharedBy: { userId: "u-ravi", label: "Ravi" } },
    { ...base, mine: true, accountId: "or", provider: "openrouter", kind: "endpoint" as const, sharedBy: { userId: "u-me", label: "Me" }, shadowedFor: ["u-ravi"] },
    { ...base, mine: false, accountId: "codex", provider: "codex", kind: "account" as const, sharedBy: { userId: "u-jo", label: "Jo" } },
  ]
  const targets = pickerTargets(shares, "u-ravi")
  // A provider scope names a builtin provider the editor shares; another sharer's account is in their pool.
  expect(targets.providers).toEqual(["claude-code"])
  expect(targets.accounts.map(({ share, shadowed }) => [share.accountId, shadowed])).toEqual([
    ["seat", false],
    ["or", true],
  ])
  // Endpoints alone offer no provider to scope to.
  expect(coverHasTarget("provider", [{ kind: "endpoint" }])).toBe(false)
  expect(coverHasTarget("provider", [{ kind: "cli" }, { kind: "endpoint" }])).toBe(false)
  expect(coverHasTarget("provider", [{ kind: "cli" }, { kind: "account" }])).toBe(true)
  expect(coverHasTarget("account", [{ kind: "endpoint" }])).toBe(true)
})

it("builds a cap from the same draft rules as a limit, under its share scope", () => {
  expect(limitDraft("share:lab", "requests", "daily", "500")).toEqual({ scope: "share:lab", kind: "requests", interval: "daily", ceiling: 500 })
  expect(limitDraft("share:lab", "requests", "daily", "2.5")).toBeNull()
  expect(limitDraft("share:lab", "usd", "weekly", "20", { id: "cap-1", revision: 3, kind: "usd" })).toEqual({ scope: "share:lab", kind: "usd", interval: "weekly", ceiling: 20, id: "cap-1", revision: 3 })
})
