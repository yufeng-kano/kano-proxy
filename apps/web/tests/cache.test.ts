import { beforeEach, expect, it, vi } from "vitest"

// docs/admin-ui.md § UX rules: sign-out clears what that user's session
// fetched, never another user's entries or the view preferences.

let store: Map<string, string>
let clearDataCaches: typeof import("@/services/cache").clearDataCaches

beforeEach(async () => {
  // A sweep silences the module for the life of the page, so each test is a new page.
  vi.resetModules()
  ;({ clearDataCaches } = await import("@/services/cache"))
  store = new Map()
  vi.stubGlobal("localStorage", {
    get length() {
      return store.size
    },
    key: (i: number) => [...store.keys()][i] ?? null,
    getItem: (k: string) => store.get(k) ?? null,
    setItem: (k: string, v: string) => void store.set(k, v),
    removeItem: (k: string) => void store.delete(k),
  })
})

const entries = (user: string) => [
  `kano-proxy:accounts:${user}:codex`,
  `kano-proxy:models:${user}`,
  `kano-proxy:custom-providers:${user}`,
  `kano-proxy:model-groups:${user}`,
  `kano-proxy:cli:${user}`,
  `kano-proxy:usage:${user}:day:2026-11-15`,
  `kano-proxy:logs:${user}`,
]

function seed() {
  for (const key of [...entries("u1"), ...entries("u10"), "kano-proxy:changelog", "kano-proxy:prefs", "kano-proxy:theme"]) {
    store.set(key, "{}")
  }
}

it("clears one user's entries and the changelog, and leaves the rest", () => {
  seed()
  clearDataCaches("u1")
  // "u10" shares "u1" as a prefix and is someone else.
  expect([...store.keys()].sort()).toEqual([...entries("u10"), "kano-proxy:prefs", "kano-proxy:theme"].sort())
})

it("without a user, clears every data entry but keeps the preferences", () => {
  seed()
  clearDataCaches()
  expect([...store.keys()].sort()).toEqual(["kano-proxy:prefs", "kano-proxy:theme"])
})

async function loadAccounts() {
  const { useAccounts } = await import("@/composables/useAccounts")
  const accounts = useAccounts()
  accounts.setUserId("u1")
  return () => accounts.loadProvider("codex")
}

async function loadCustomProviders() {
  const { useCustomProviders } = await import("@/composables/useCustomProviders")
  const custom = useCustomProviders()
  custom.setUserId("u1")
  return () => custom.load()
}

async function loadModelGroups() {
  const { useModelGroups } = await import("@/composables/useModelGroups")
  const groups = useModelGroups()
  groups.setUserId("u1")
  return () => groups.load()
}

async function loadCli() {
  const { useCli } = await import("@/composables/useCli")
  const cli = useCli()
  cli.setUserId("u1")
  return () => cli.load()
}

it.each([
  { page: "accounts", prepare: loadAccounts },
  { page: "custom providers", prepare: loadCustomProviders },
  { page: "model groups", prepare: loadModelGroups },
  { page: "CLI", prepare: loadCli },
])("a response that lands after sign-out is not cached: $page", async ({ prepare }) => {
  let answer = () => {}
  const answered = new Promise<void>((resolve) => (answer = resolve))
  vi.stubGlobal("fetch", async () => {
    await answered
    const body = { accounts: [], strategy: "ordered", providers: [], shared: [], groups: [], devices: [] }
    return new Response(JSON.stringify(body), { headers: { "content-type": "application/json" } })
  })
  const load = await prepare()
  const loading = load()
  clearDataCaches("u1")
  answer()
  await loading
  expect([...store.keys()]).toEqual([])
})

it("a sign-out in one tab clears the cache again and stops caching in the others", async () => {
  let onStorage = (_event: { key: string; newValue: string | null }) => {}
  vi.stubGlobal("window", { addEventListener: (_type: string, listener: typeof onStorage) => (onStorage = listener) })
  vi.resetModules()
  const otherTab = await import("@/services/cache")
  const sent: { key: string; newValue: string | null }[] = []
  const { setItem, removeItem } = localStorage
  vi.spyOn(localStorage, "setItem").mockImplementation((key, value) => (sent.push({ key, newValue: value }), setItem(key, value)))
  vi.spyOn(localStorage, "removeItem").mockImplementation((key) => (sent.push({ key, newValue: null }), removeItem(key)))

  clearDataCaches("u1")
  const events = sent.splice(0)
  // Written by the other tab after this one's sweep, before it hears of it.
  otherTab.writeModelGroupsCache("u1", [])
  events.forEach(onStorage)
  expect([...store.keys()]).toEqual([])
  otherTab.writeModelGroupsCache("u1", [])
  expect([...store.keys()]).toEqual([])
})
