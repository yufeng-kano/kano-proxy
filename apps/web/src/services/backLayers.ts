/**
 * Back closes what is open before it leaves the page (docs/admin-ui.md § Back).
 *
 * Every open layer (a dialog, the drawer, a phone's detail view) owns one
 * browser history entry with the page's own URL. Going back pops that entry and
 * closes the layer; closing the layer any other way takes the entry out again.
 *
 * `history.state.layers` counts the entries the browser holds for the page's
 * layers, and `sync()` makes that count match the layers that are open. It runs
 * a tick later, so one layer replacing another costs no history at all.
 *
 * The router must not see these moves: to it they are navigations to the page
 * it is already on, and one would cancel a real navigation in flight.
 */
import { nextTick, onBeforeUnmount, onMounted, ref, watch } from "vue"
import { START_LOCATION, useRoute, type RouteLocationNormalized, type Router } from "vue-router"

type Layer = {
  close: () => void
  /** False where the layer does not apply now, such as a detail shown beside its list. It keeps its place. */
  active: boolean
}

/** A navigation waits this long for the browser to report a `history.go()`, then goes on without it. */
const SETTLE_TIMEOUT_MS = 2000

let router: Router | null = null
/** In the order they opened, so the last one is on top. */
let opened: Layer[] = []
/** The router's position in history: of the entry the browser is on, and of the last finished navigation. */
let entryPosition: unknown
let routePosition: unknown
/** The browser is going back over entries of layers that have closed; `from` is the count it left. */
let settling: { from: number; done: Promise<void>; finish: () => void } | null = null
/** The navigation to another page in progress. Its page's layers go with the page, unless it fails. */
let leaving: RouteLocationNormalized | null = null

function activeLayers(): Layer[] {
  return leaving ? [] : opened.filter((layer) => layer.active)
}

function entryLayers(): number {
  const count: unknown = window.history.state?.layers
  return typeof count === "number" ? count : 0
}

function sync(): void {
  if (!router || router.currentRoute.value === START_LOCATION) return
  const held = entryLayers()
  // One `go()` at a time: until it lands, the count still names the old entry.
  if (settling && settling.from === held) return
  settling = null
  const wanted = activeLayers().length
  if (held > wanted) {
    let finish = () => {}
    const done = new Promise<void>((resolve) => {
      finish = resolve
    })
    settling = { from: held, done, finish }
    window.setTimeout(finish, SETTLE_TIMEOUT_MS)
    window.history.go(wanted - held)
    return
  }
  for (let count = held + 1; count <= wanted; count += 1) {
    window.history.pushState({ ...window.history.state, layers: count }, "")
  }
}

function syncSoon(): void {
  void nextTick(sync)
}

function onPopState(event: PopStateEvent): void {
  if (!router) return
  const previous = entryPosition
  entryPosition = event.state?.position
  const own = settling
  settling = null
  own?.finish()
  // Another position is the router's navigation; the layers follow when it ends.
  if (entryPosition === undefined || entryPosition !== previous) return

  event.stopImmediatePropagation()
  const held = entryLayers()
  // The query may have changed while the layer was open; the page has one URL.
  // `layers` is written even when it is 0: the router copies its last state
  // into this entry on the next push, and that one may still name a layer.
  const current = router.currentRoute.value.fullPath
  window.history.replaceState({ ...event.state, layers: held, current }, "", router.resolve(current).href)
  if (!own) for (const layer of activeLayers().slice(held).reverse()) layer.close()
  // A layer may refuse, such as a dialog that is saving: it gets its entry back.
  syncSoon()
}

/** Before the router is created: its own `popstate` listener has to come second. */
export function listenForBack(): void {
  window.addEventListener("popstate", onPopState, { capture: true })
}

export function attachBackLayers(instance: Router): void {
  router = instance
  entryPosition = window.history.state?.position

  instance.beforeEach(async (to, from) => {
    // The first navigation, or the browser's own Back or Forward: the entry has already changed.
    if (from === START_LOCATION || window.history.state?.position !== routePosition) return
    // Closed layers give their entries back first, so the page being left is one entry.
    await nextTick()
    if (to.path !== from.path) leaving = to
    sync()
    await settling?.done
  })
  const end = (to: RouteLocationNormalized) => {
    if (leaving === to) leaving = null
    syncSoon()
  }
  instance.afterEach((to, _from, failure) => {
    if (!failure) entryPosition = routePosition = window.history.state?.position
    end(to)
  })
  instance.onError((_error, to) => end(to))
}

/**
 * Makes Back close this layer while `open` holds. With `media`, only where it
 * matches: a phone's detail view is a layer, the same pane beside its list is not.
 */
export function useBackLayer(open: () => boolean, close: () => void, media?: string, applies: () => boolean = () => true): void {
  const query = media ? window.matchMedia(media) : null
  const matches = ref(query?.matches ?? true)
  const isActive = () => matches.value && applies()
  const layer: Layer = { close, active: isActive() }
  const onChange = () => {
    matches.value = query?.matches ?? true
  }
  const drop = () => {
    opened = opened.filter((item) => item !== layer)
    syncSoon()
  }
  watch(
    open,
    (isOpen) => {
      if (!isOpen) drop()
      else {
        opened.push(layer)
        syncSoon()
      }
    },
    { immediate: true },
  )
  watch(isActive, (active) => {
    layer.active = active
    syncSoon()
  })
  onMounted(() => query?.addEventListener("change", onChange))
  onBeforeUnmount(() => {
    query?.removeEventListener("change", onChange)
    drop()
  })
}

/**
 * A page's own detail view. It stands aside while Settings is open over the
 * page: Settings has its own entry, and one added on top would take its Back.
 */
export function useBackView(open: () => boolean, close: () => void, media: string): void {
  const route = useRoute()
  useBackLayer(open, close, media, () => route.query.settings === undefined)
}

/** A menu or popover: on touch, where Back is a gesture and no Escape is at hand. */
export const TOUCH = "(pointer: coarse)"
