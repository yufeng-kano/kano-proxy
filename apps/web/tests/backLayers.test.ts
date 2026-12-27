import { afterEach, beforeEach, expect, it, vi } from "vitest"
import { createRouter, createWebHistory, type Router } from "vue-router"
import { effectScope, nextTick, ref, type EffectScope, type Ref } from "vue"

type Entry = { state: unknown; url: string }

/** A tab's session history: `go()` lands later and fires `popstate`, as in a browser. */
function browser(url: string) {
  const tab = { delay: 1 }
  const entries: Entry[] = [{ state: null, url: "/before" }, { state: null, url }]
  let index = 1
  const listeners: ((event: PopStateEvent) => void)[] = []
  const location = { get pathname() { return entries[index]!.url.split("?")[0]! }, get search() { return entries[index]!.url.slice(this.pathname.length) }, hash: "", host: "app.test", protocol: "https:", href: "" }
  const history = {
    get state() { return structuredClone(entries[index]!.state) },
    get length() { return entries.length },
    pushState(state: unknown, _title: string, to?: string) {
      entries.splice(index + 1, entries.length, { state: structuredClone(state), url: path(to) })
      index += 1
    },
    replaceState(state: unknown, _title: string, to?: string) {
      entries[index] = { state: structuredClone(state), url: path(to) }
    },
    go(delta: number) {
      setTimeout(() => {
        index = Math.max(0, Math.min(entries.length - 1, index + delta))
        let stopped = false
        const event = { state: history.state, stopImmediatePropagation: () => { stopped = true } } as unknown as PopStateEvent
        for (const listener of listeners) if (!stopped) listener(event)
      }, tab.delay)
    },
  }
  function path(to?: string): string {
    return to === undefined ? entries[index]!.url : to.replace("https://app.test", "")
  }
  const window = {
    location, history, setTimeout,
    addEventListener: (type: string, listener: (event: PopStateEvent) => void) => { if (type === "popstate") listeners.push(listener) },
    removeEventListener: () => {},
  }
  return { tab, window, reload: () => { listeners.length = 0 }, urls: () => entries.slice(0, index + 1).map(entry => entry.url) }
}

let tab: ReturnType<typeof browser>
let router: Router
let scope: EffectScope
/** What the lazy page is waiting for. */
let gate: Promise<never>
let useBackLayer: typeof import("@/services/backLayers").useBackLayer

const settle = () => new Promise(resolve => setTimeout(resolve, 20))
async function back() {
  tab.window.history.go(-1)
  await settle()
}
function layer(open: Ref<boolean>, close = () => { open.value = false }, applies?: Ref<boolean>) {
  scope.run(() => useBackLayer(() => open.value, close, undefined, applies && (() => applies.value)))
}
/** Loads the app on the entry the tab is on, as a reload does. */
async function load() {
  vi.resetModules()
  tab.reload()
  const service = await import("@/services/backLayers")
  useBackLayer = service.useBackLayer
  service.listenForBack()
  const page = { render: () => null }
  router = createRouter({ history: createWebHistory("/"), routes: [
    { path: "/list", component: page },
    { path: "/other", component: page },
    { path: "/broken", component: () => gate },
  ] })
  service.attachBackLayers(router)
  await router.push(tab.urls().at(-1)!)
  await settle()
}

beforeEach(async () => {
  tab = browser("/list")
  vi.stubGlobal("window", tab.window)
  vi.stubGlobal("location", tab.window.location)
  vi.stubGlobal("history", tab.window.history)
  vi.stubGlobal("document", { querySelector: () => null, addEventListener: () => {}, removeEventListener: () => {} })
  vi.spyOn(console, "warn").mockImplementation(() => {}) // onBeforeUnmount outside a component
  scope = effectScope()
  await load()
})

afterEach(() => {
  scope.stop()
  vi.unstubAllGlobals()
  vi.restoreAllMocks()
})

it("closes the open layer instead of leaving, then leaves", async () => {
  const open = ref(false)
  layer(open)
  await router.push("/other")
  open.value = true
  await settle()
  expect(tab.urls()).toEqual(["/before", "/list", "/other", "/other"])
  await back()
  expect(open.value).toBe(false)
  expect(router.currentRoute.value.path).toBe("/other")
  await back()
  expect(router.currentRoute.value.path).toBe("/list")
})

it("takes the entry out when the layer closes by itself", async () => {
  const open = ref(true)
  layer(open)
  await settle()
  open.value = false
  await settle()
  expect(tab.urls()).toEqual(["/before", "/list"])
})

it("closes one layer at a time, the top one first", async () => {
  const dialog = ref(true), confirm = ref(false)
  layer(dialog)
  layer(confirm)
  await settle()
  confirm.value = true
  await settle()
  await back()
  expect([dialog.value, confirm.value]).toEqual([true, false])
  await back()
  expect(dialog.value).toBe(false)
  expect(tab.urls()).toEqual(["/before", "/list"])
})

it("costs no history when one layer replaces another", async () => {
  const menu = ref(true), dialog = ref(false)
  layer(menu)
  layer(dialog)
  await settle()
  const go = vi.spyOn(tab.window.history, "go")
  menu.value = false
  dialog.value = true
  await settle()
  expect(go).not.toHaveBeenCalled()
  expect(tab.urls()).toEqual(["/before", "/list", "/list"])
})

it("gives a layer that refuses to close its entry back", async () => {
  const open = ref(true)
  const close = vi.fn()
  layer(open, close)
  await settle()
  await back()
  expect(close).toHaveBeenCalledOnce()
  expect(tab.urls()).toEqual(["/before", "/list", "/list"])
})

it("leaves no entry of the layer behind a link pressed inside it", async () => {
  const drawer = ref(true)
  layer(drawer)
  await settle()
  await router.push("/other")
  drawer.value = false
  await settle()
  expect(tab.urls()).toEqual(["/before", "/list", "/other"])
})

it("keeps the query a layer changed when it closes", async () => {
  const detail = ref(false)
  layer(detail)
  detail.value = true
  await router.replace("/list?g=beta")
  await settle()
  await back()
  expect(detail.value).toBe(false)
  expect(tab.urls()).toEqual(["/before", "/list?g=beta"])
  expect(router.currentRoute.value.query.g).toBe("beta")
})

it("lets a navigation started with the close win over it", async () => {
  const dialog = ref(true)
  layer(dialog)
  await settle()
  dialog.value = false
  await router.replace("/list?g=new")
  await nextTick()
  await settle()
  expect(tab.urls()).toEqual(["/before", "/list?g=new"])
  expect(router.currentRoute.value.query.g).toBe("new")
})

it("drops the entries of layers a reload closed, and still settles the next navigation", async () => {
  layer(ref(true))
  await settle()
  scope.stop()
  scope = effectScope()
  await load()
  expect(tab.urls()).toEqual(["/before", "/list"])
  const drawer = ref(true)
  layer(drawer)
  await settle()
  drawer.value = false
  await router.push("/list?settings=general")
  await settle()
  expect(router.currentRoute.value.query.settings).toBe("general")
  expect(tab.urls()).toEqual(["/before", "/list", "/list?settings=general"])
})

it("adds no entry over a routed dialog for the view beneath it", async () => {
  const detail = ref(true), applies = ref(true)
  layer(detail, undefined, applies)
  await settle()
  await router.push("/list?settings=general")
  applies.value = false
  await settle()
  expect(tab.urls()).toEqual(["/before", "/list", "/list", "/list?settings=general"])
  await back()
  applies.value = true
  await settle()
  expect(router.currentRoute.value.fullPath).toBe("/list")
  expect(detail.value).toBe(true)
  await back()
  expect(detail.value).toBe(false)
})

it("keeps a layer's place while it does not apply", async () => {
  const detail = ref(true), dialog = ref(false), portrait = ref(true)
  layer(detail, undefined, portrait)
  layer(dialog)
  await settle()
  dialog.value = true
  await settle()
  portrait.value = false
  await settle()
  portrait.value = true
  await settle()
  await back()
  expect([detail.value, dialog.value]).toEqual([true, false])
})

it("goes back only once when the browser is slow to report it", async () => {
  const dialog = ref(true), other = ref(false)
  layer(dialog)
  layer(other)
  await settle()
  tab.tab.delay = 60
  const go = vi.spyOn(tab.window.history, "go")
  dialog.value = false
  await settle()
  other.value = true
  await settle()
  other.value = false
  await settle()
  expect(go).toHaveBeenCalledOnce()
  await new Promise(resolve => setTimeout(resolve, 80))
  expect(tab.urls()).toEqual(["/before", "/list"])
})

it("puts the layers back when the page they were left for fails to load", async () => {
  const detail = ref(true)
  layer(detail)
  await settle()
  gate = Promise.reject(new Error("chunk"))
  gate.catch(() => {})
  await router.push("/broken").catch(() => {})
  await settle()
  expect(tab.urls()).toEqual(["/before", "/list", "/list"])
  await back()
  expect(detail.value).toBe(false)
  expect(router.currentRoute.value.path).toBe("/list")
})

it("hears a Forward that overtakes a Back still loading", async () => {
  let fail = (_: Error) => {}
  gate = new Promise<never>((_, reject) => { fail = reject })
  gate.catch(() => {})
  tab.window.history.replaceState({ ...(tab.window.history.state as object), current: "/broken" }, "", "/broken")
  tab.window.history.pushState({ back: "/broken", current: "/other", forward: null, replaced: false, position: 2, scroll: null }, "", "/other")
  await load()
  await back()
  tab.window.history.go(1)
  await settle()
  fail(new Error("chunk"))
  await settle()
  expect(tab.urls().at(-1)).toBe("/other")
  expect(router.currentRoute.value.path).toBe("/other")
})
