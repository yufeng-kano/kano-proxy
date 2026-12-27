<script setup lang="ts">
/**
 * A table cell's summary that opens its detail: hover or focus shows it, a
 * tap or click pins it, Escape or a press outside closes it. Teleported and
 * placed from the trigger's rect, because the card body it sits in scrolls
 * and would clip it; anything that scrolls the trigger away closes it.
 */
import { nextTick, onBeforeUnmount, ref, useId, watch } from "vue"
import { TOUCH, useBackLayer } from "@/services/backLayers"

defineProps<{
  /** The panel's accessible name. */
  label: string
}>()

defineSlots<{
  /** The summary inside the trigger button. */
  trigger: () => unknown
  /** The detail. */
  default: () => unknown
}>()

const id = useId()
const open = ref(false), pinned = ref(false)
useBackLayer(() => pinned.value, close, TOUCH)
const trigger = ref<HTMLButtonElement | null>(null), panel = ref<HTMLElement | null>(null)
const position = ref({ top: "0px", left: "0px" })
let timer: ReturnType<typeof setTimeout> | undefined
function show() { clearTimeout(timer); open.value = true }
function leave() { clearTimeout(timer); timer = setTimeout(() => { if (!pinned.value && document.activeElement !== trigger.value) open.value = false }, 120) }
function close() { clearTimeout(timer); pinned.value = false; open.value = false }
function toggle() { if (pinned.value) close(); else { pinned.value = true; show() } }
function outside(event: PointerEvent) { if (!trigger.value?.contains(event.target as Node) && !panel.value?.contains(event.target as Node)) close() }
function escape(event: KeyboardEvent) { if (event.key === "Escape") { close(); event.preventDefault() } }
function moved(event: Event) { if (!panel.value?.contains(event.target as Node)) close() }
watch(open, async value => {
  if (value) {
    await nextTick()
    if (!open.value) return
    const rect = trigger.value?.getBoundingClientRect(), box = panel.value?.getBoundingClientRect()
    if (!rect || !box) return
    position.value = { top: `${Math.max(8, Math.min(rect.bottom + 6, window.innerHeight - box.height - 8))}px`, left: `${Math.max(8, Math.min(rect.left, window.innerWidth - box.width - 8))}px` }
    document.addEventListener("pointerdown", outside)
    document.addEventListener("keydown", escape)
    window.addEventListener("scroll", moved, true)
    window.addEventListener("resize", close)
  } else cleanup()
})
function cleanup() {
  document.removeEventListener("pointerdown", outside); document.removeEventListener("keydown", escape)
  window.removeEventListener("scroll", moved, true); window.removeEventListener("resize", close)
}
onBeforeUnmount(() => { clearTimeout(timer); cleanup() })
</script>

<template>
  <button ref="trigger" type="button" class="details-trigger" :aria-expanded="open" :aria-controls="id" :aria-describedby="open ? id : undefined"
    @pointerenter="show" @pointerleave="leave" @focus="show" @blur="leave" @click="toggle">
    <slot name="trigger" />
  </button>
  <Teleport to="body">
    <div v-if="open" :id="id" ref="panel" class="details-panel" role="region" :aria-label="label" :style="position" @pointerenter="show" @pointerleave="leave">
      <slot />
    </div>
  </Teleport>
</template>

<style scoped>
.details-trigger { border: 0; border-bottom: 1px dotted var(--muted); padding: 2px 0; background: transparent; color: inherit; font: inherit; text-align: left; cursor: pointer; overflow-wrap: anywhere; }
.details-trigger:focus-visible { outline: 2px solid var(--ring-border); outline-offset: 4px; }
.details-panel { position: fixed; z-index: 65; width: min(320px, calc(100vw - 32px)); max-height: min(420px, calc(100dvh - 32px)); box-sizing: border-box; overflow-y: auto; overscroll-behavior: contain; padding: var(--space-4); border: 1px solid var(--border); border-radius: var(--radius); background: var(--surface); box-shadow: var(--shadow-lg); }
</style>
