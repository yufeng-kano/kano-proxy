/**
 * Back closes what is open before it leaves the page (docs/admin-ui.md § Back).
 *
 * Every open layer (a dialog, the drawer, a phone's detail view) owns one
 * browser history entry with the page's own URL. Going back pops that entry and
 * closes the layer; closing the layer any other way takes the entry out again.
 *
 * `layers` is what is open and `history.state.layers` is how many entries the
 * browser holds for it; `sync()` makes the second match the first. It runs a
 * tick later, so one layer replacing another costs no history at all.
 *
 * The router must not see these moves: to it they are navigations to the page
 * it is already on, and one would cancel a real navigation in flight.
 */
import { nextTick, onBeforeUnmount, ref, watch } from "vue"
import type { Router } from "vue-router"

type Layer = { close: () => void }

/** Longer than any browser takes to report its own `history.go()`. */
const SETTLE_TIMEOUT_MS = 500

let router: Router | null = null
let layers: Layer[] = []
/** The router's position in history; entries that share it differ only in layers. */
let position: unknown
/** The browser is going back over entries of layers that have closed. */
let settling: { done: Promise<void>; finish: () => void } | null = null
/** The navigation the guard sees next was started by the browser's own buttons. */
let traversing = false

function entryLayers(): number {
  const count: unknown = window.history.state?.layers
  return typeof count === "number" ? count : 0
}

function sync(): void {
  if (!router || settling) return
  const held = entryLayers()
  if (held > layers.length) {
    let finish = () => {}
    const done = new Promise<void>((resolve) => {
      finish = resolve
    })
    const current = { done, finish }
    settling = current
    // A guard waits for this; never let a lost event hold up navigation.
    window.setTimeout(() => {
      if (settling === current) settle()
    }, SETTLE_TIMEOUT_MS)
    window.history.go(layers.length - held)
    return
  }
  for (let count = held + 1; count <= layers.length; count += 1) {
    window.history.pushState({ ...window.history.state, layers: count }, "")
  }
}

function settle(): void {
  settling?.finish()
  settling = null
  sync()
}

function onPopState(event: PopStateEvent): void {
  if (!router) return
  const held = entryLayers()
  if (position !== undefined && event.state?.position === position) {
    event.stopImmediatePropagation()
    // The query may have changed while the layer was open; the page has one URL.
    // `layers` is written even when it is 0: the router copies its last state
    // into this entry on the next push, and that one may still name a layer.
    const current = router.currentRoute.value.fullPath
    window.history.replaceState({ ...event.state, layers: held, current }, "", router.resolve(current).href)
  } else {
    traversing = true
  }
  if (settling) {
    settle()
    return
  }
  for (const layer of layers.slice(held).reverse()) layer.close()
  // A layer may refuse, such as a dialog that is saving: it gets its entry back.
  void nextTick(sync)
}

function add(layer: Layer): void {
  layers.push(layer)
  void nextTick(sync)
}

function remove(layer: Layer): void {
  if (!layers.includes(layer)) return
  layers = layers.filter((item) => item !== layer)
  void nextTick(sync)
}

/** Before the router is created: its own `popstate` listener has to come second. */
export function listenForBack(): void {
  window.addEventListener("popstate", onPopState, { capture: true })
}

export function attachBackLayers(instance: Router): void {
  router = instance
  instance.beforeEach(async (to, from) => {
    if (traversing) {
      traversing = false
      return
    }
    // Closed layers give their entries back first, so the page being left is one entry.
    await nextTick()
    // A link inside an open layer: the page under it goes, and the layer with it.
    if (to.path !== from.path) layers = []
    sync()
    await settling?.done
  })
  instance.afterEach(() => {
    position = window.history.state?.position
  })
  // A reload keeps the entries of layers that are gone.
  void instance.isReady().then(() => nextTick(sync))
}

/**
 * Makes Back close this layer while `open` holds. With `media`, only where it
 * matches: a phone's detail view is a layer, the same pane beside its list is not.
 */
export function useBackLayer(open: () => boolean, close: () => void, media?: string): void {
  const layer: Layer = { close }
  const query = media ? window.matchMedia(media) : null
  const matches = ref(query?.matches ?? true)
  const onChange = () => {
    matches.value = query?.matches ?? true
  }
  query?.addEventListener("change", onChange)
  watch(
    () => open() && matches.value,
    (active) => (active ? add(layer) : remove(layer)),
    { immediate: true },
  )
  onBeforeUnmount(() => {
    query?.removeEventListener("change", onChange)
    remove(layer)
  })
}

/** A menu or popover: on touch, where Back is a gesture and no Escape is at hand. */
export const TOUCH = "(pointer: coarse)"
