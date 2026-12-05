<script setup lang="ts">
/**
 * One upstream usage window (5h, Week, …) as a labelled meter.
 *
 * `utilization` is always a percent (0–100), never a 0–1 fraction — adapters
 * normalize upstream values to that scale, so this renders it directly with no
 * rescaling heuristic.
 *
 * The fill escalates through amber to red: on a quota, a higher number
 * genuinely is worse. The percentage is always printed beside the bar, so the
 * escalation is emphasis, not the only signal.
 *
 * The columns belong to the parent list (AccountCard's `.windows`), which this
 * joins as a subgrid: every bar in a list ends at the same x however wide one
 * amount is. Outside a grid it would collapse to one column.
 *
 * A window of a day or longer also carries the pace mark: where even use
 * would stand at the end of today (docs/admin-ui.md § Providers page). It is
 * a guide only, so it never touches the fill's colour.
 */
import { computed, onBeforeUnmount, ref } from "vue"
import { useI18n } from "@/i18n"
import { pacePercent, paceSettings } from "@/services/pace"
import type { UsageWindow } from "@/types"

const props = defineProps<{ window: UsageWindow }>()

const { t, format } = useI18n()

const pct = computed(() => {
  const u = props.window.utilization
  if (u == null || Number.isNaN(u)) return null
  return Math.max(0, Math.min(100, Math.round(u)))
})

const level = computed(() => {
  if (pct.value == null) return ""
  if (pct.value >= 90) return "full"
  if (pct.value >= 70) return "high"
  return ""
})

const resetText = computed(() =>
  props.window.resets_at
    ? t("providers.usage.resets", { when: format.relative(props.window.resets_at) })
    : null,
)

// Recomputed when the bar gets a new window or the settings change. Each of the
// page's 2 min polls hands it a new window, which moves the mark across the
// day boundary without a reload.
const pace = computed(() => pacePercent(props.window, paceSettings.value, new Date()))
const paceText = computed(() => (pace.value == null ? "" : format.percentValue(pace.value)))

// Near either end the tooltip is pinned to that end, so it never spills past the track.
const tipStyle = computed(() => {
  const at = pace.value ?? 0
  if (at < 15) return { left: "0" }
  if (at > 85) return { right: "0" }
  return { left: `${at}%`, transform: "translateX(-50%)" }
})

// Hover shows the explanation with a mouse; on touch, where there is no
// hover, a tap shows it for a few seconds, so it never lingers over the bars
// above. Screen readers get the same sentence in the reset line, so the
// tooltip itself stays out of the accessibility tree.
const TOUCH_TIP_MS = 3000
const tip = ref(false)
let tipTimer: ReturnType<typeof setTimeout> | undefined
function onPointerEnter(event: PointerEvent) {
  if (event.pointerType === "mouse") tip.value = true
}
function onPointerLeave(event: PointerEvent) {
  if (event.pointerType === "mouse") tip.value = false
}
function onPointerUp(event: PointerEvent) {
  if (event.pointerType === "mouse") return
  clearTimeout(tipTimer)
  tip.value = !tip.value
  if (tip.value) tipTimer = setTimeout(() => (tip.value = false), TOUCH_TIP_MS)
}
onBeforeUnmount(() => clearTimeout(tipTimer))
</script>

<template>
  <div class="usage">
    <span class="usage-label">{{ window.label }}</span>
    <div
      class="track"
      role="meter"
      :aria-valuenow="pct ?? undefined"
      aria-valuemin="0"
      aria-valuemax="100"
      :aria-label="window.label"
      @pointerenter="onPointerEnter"
      @pointerleave="onPointerLeave"
      @pointerup="onPointerUp"
    >
      <div class="fill" :class="level" :style="{ width: `${pct ?? 0}%` }" />
      <template v-if="pace != null">
        <span class="pace-mark" :style="{ left: `${pace}%` }" aria-hidden="true" />
        <span v-if="tip" class="pace-tip" :style="tipStyle" aria-hidden="true">
          {{ t("providers.usage.paceTip", { pct: paceText }) }}
        </span>
      </template>
    </div>
    <span class="usage-value tabular">{{ window.value ?? format.percentValue(pct) }}</span>
    <span v-if="resetText || pace != null" class="usage-reset">
      <span v-if="resetText">{{ resetText }}</span>
      <template v-if="pace != null">
        <span v-if="resetText" aria-hidden="true">·</span>
        <span class="pace" aria-hidden="true">
          <span class="pace-glyph" />{{ t("providers.usage.pace", { pct: paceText }) }}
        </span>
        <span class="sr-only">{{ t("providers.usage.paceTip", { pct: paceText }) }}</span>
      </template>
    </span>
  </div>
</template>

<style scoped>
/* Columns and the gap between them come from the list; only the gap between
   the meter line and its reset line is this component's. */
.usage {
  display: grid;
  grid-column: 1 / -1;
  grid-template-columns: subgrid;
  align-items: center;
  row-gap: var(--space-3);
}

.usage-label {
  font-size: var(--text-xs);
  font-weight: var(--weight-medium);
  color: var(--text-secondary);
  overflow: hidden;
  text-overflow: ellipsis;
  white-space: nowrap;
}

/* Not clipped: the pace mark stands taller than the track, and the fill
   rounds its own ends. */
.track {
  position: relative;
  height: 5px;
  border-radius: var(--radius-full);
  background: var(--bar-track);
}

.fill {
  height: 100%;
  border-radius: var(--radius-full);
  background: var(--bar-fill);
  transition: width var(--duration-slow) var(--ease);
}

.fill.high {
  background: var(--bar-high);
}

.fill.full {
  background: var(--bar-full);
}

.usage-value {
  font-size: var(--text-xs);
  color: var(--text-secondary);
  text-align: right;
}

.usage-reset {
  display: flex;
  flex-wrap: wrap;
  align-items: center;
  gap: var(--space-1) 6px;
  grid-column: 2 / -1;
  margin-top: calc(var(--space-1) * -1);
  font-size: var(--text-2xs);
  color: var(--faint);
}

/* The surface-coloured edge lets the mark show on the empty track and cut
   through the fill alike. */
.pace-mark {
  position: absolute;
  top: -4px;
  width: 2px;
  height: 13px;
  margin-left: -1px;
  border-radius: 1px;
  background: var(--text-secondary);
  box-shadow: 0 0 0 1.5px var(--surface);
  pointer-events: none;
}

.pace-tip {
  position: absolute;
  bottom: 14px;
  z-index: 1;
  padding: var(--space-1) var(--space-2);
  border-radius: var(--radius-sm);
  background: var(--text);
  color: var(--surface);
  font-size: var(--text-2xs);
  white-space: nowrap;
  pointer-events: none;
}

/* A small copy of the mark, so the number and the mark read as one thing. */
.pace {
  display: inline-flex;
  align-items: center;
  gap: 5px;
  color: var(--text-secondary);
  font-weight: var(--weight-medium);
}

.pace-glyph {
  width: 2px;
  height: 9px;
  border-radius: 1px;
  background: var(--text-secondary);
}

@media (max-width: 640px) {
  .usage {
    row-gap: var(--space-2);
  }
}
</style>
