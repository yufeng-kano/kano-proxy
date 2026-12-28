import { expect, it } from "vitest"
import { asBuiltin, identityOf, isTargetId, prefixOf, toModelRow } from "@/services/groupTargets"

// docs/providers.md § Model groups: `provider/model`, split at the first slash only.

it("reads a target id at its first slash", () => {
  expect(prefixOf("lab/org/deep")).toBe("lab")
  expect(prefixOf("opus")).toBe("")
  expect(["lab/org/deep", "opus", "/opus", "lab/"].map(isTargetId)).toEqual([true, false, false, false])
})

it("tells a builtin provider from a custom slug", () => {
  expect(asBuiltin("claude-code")).toBe("claude-code")
  expect(asBuiltin("lab")).toBeNull()
})

it("treats the same model on another account as another target", () => {
  const pooled = { model: "codex/gpt-5", account_id: null }
  expect(identityOf(pooled)).not.toBe(identityOf({ ...pooled, account_id: "a1" }))
  expect(identityOf(pooled)).toBe(identityOf({ ...pooled }))
})

it("keys every row on its own", () => {
  const target = { model: "codex/gpt-5", account_id: null, account_label: null }
  const rows = [toModelRow({ name: "a", targets: [target, target] }), toModelRow({ name: "a", targets: [target] })]
  const uids = rows.flatMap((row) => [row.uid, ...row.targets.map((t) => t.uid)])
  expect(new Set(uids).size).toBe(uids.length)
})
