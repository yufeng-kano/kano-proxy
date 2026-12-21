import { describe, expect, it } from "vitest"
import { clearRetiredStorage } from "../src/services/retiredStorage"

/** A `Storage` whose key order follows insertion, like the browser's. */
function memory(entries: Record<string, string>) {
  const data = new Map(Object.entries(entries))
  return {
    get length() { return data.size },
    key: (index: number) => [...data.keys()][index] ?? null,
    removeItem: (key: string) => { data.delete(key) },
    keys: () => [...data.keys()],
  }
}

describe("retired browser storage", () => {
  it("removes every user's retired billing snapshot and nothing else", () => {
    const store = memory({
      "kano-proxy-cloud:billing:usr_a": "{}",
      "kano-proxy-cloud:team:usr_a": "{}",
      "kano-proxy:changelog": "{}",
      "kano-proxy-cloud:billing:usr_b": "{}",
      "kano-proxy-cloud:billing": "not under the prefix",
      "unrelated": "1",
    })
    clearRetiredStorage(store)
    expect(store.keys()).toEqual(["kano-proxy-cloud:team:usr_a", "kano-proxy:changelog", "kano-proxy-cloud:billing", "unrelated"])
  })

  it("tolerates a missing or failing storage", () => {
    expect(() => clearRetiredStorage(null)).not.toThrow()
    const broken = { length: 1, key: () => { throw new Error("blocked") }, removeItem: () => {} }
    expect(() => clearRetiredStorage(broken)).not.toThrow()
  })
})
