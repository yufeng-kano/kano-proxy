<script setup lang="ts">
/**
 * The context gauge at the foot of a Remote Control session, and the panel it
 * opens (docs/remote-control.md § Context usage). Every number is a
 * `message.usage` field of the session file or a sum of them. The limit comes
 * from Claude Code's own catalog; without one there is a count and no percent.
 *
 * Not modal, like the Logs Columns panel: Escape or a press outside closes it.
 */
import { computed, nextTick, onBeforeUnmount, ref, useId, watch } from "vue"
import AppButton from "@/components/ui/AppButton.vue"
import { useI18n } from "@/i18n"
import { contextTokens, sessionTotals, type SessionFacts } from "@/services/remoteControl"
import { TOUCH, useBackLayer } from "@/services/backLayers"

const props = defineProps<{
  facts: SessionFacts
  /** Tokens the current model accepts; null when nobody states it. */
  limit: number | null
  /** Earlier entries fell out of the relay, so the totals miss them. */
  partial: boolean
  /** `/compact` cannot be sent now. */
  disabled: boolean
}>()

const emit = defineEmits<{ compact: [] }>()

const { t, format } = useI18n()
const id = useId()
const open = ref(false)
useBackLayer(() => open.value, () => close(true), TOUCH)
const wrap = ref<HTMLElement | null>(null)
const trigger = ref<HTMLButtonElement | null>(null)
const panel = ref<HTMLElement | null>(null)

const used = computed(() => (props.facts.latest ? contextTokens(props.facts.latest) : null))
const ratio = computed(() => (used.value !== null && props.limit ? used.value / props.limit : null))

const label = computed(() => {
  if (used.value === null) return t("remote.usage.none")
  if (ratio.value !== null) return t("remote.usage.percent", { percent: format.percent(ratio.value) })
  return t("remote.usage.tokens", { tokens: format.compact(used.value) })
})

const parts = computed(() => {
  const latest = props.facts.latest
  if (!latest) return []
  return [
    { key: "cacheRead", label: t("remote.usage.cacheRead"), tokens: latest.cacheRead },
    { key: "cacheWrite", label: t("remote.usage.cacheWrite"), tokens: latest.cacheWrite },
    { key: "input", label: t("remote.usage.input"), tokens: latest.input },
  ]
})

const free = computed(() => (used.value !== null && props.limit ? Math.max(0, props.limit - used.value) : null))

const totals = computed(() => {
  const total = sessionTotals(props.facts)
  const read = contextTokens(total)
  return [
    { label: t("remote.usage.cacheRead"), value: format.compact(total.cacheRead) },
    { label: t("remote.usage.cacheWrite"), value: format.compact(total.cacheWrite) },
    { label: t("remote.usage.input"), value: format.compact(total.input) },
    { label: t("remote.usage.output"), value: format.compact(total.output) },
    { label: t("remote.usage.cacheRate"), value: format.percent(read > 0 ? total.cacheRead / read : null) },
  ]
})

const compacted = computed(() => {
  const last = props.facts.compaction
  if (!last?.at) return null
  const when = format.relative(last.at)
  return last.before && last.after
    ? t("remote.usage.compactedFrom", { when, before: format.compact(last.before), after: format.compact(last.after) })
    : t("remote.usage.compacted", { when })
})

function close(refocus: boolean): void {
  if (!open.value) return
  open.value = false
  if (refocus) trigger.value?.focus()
}

function onPointerDown(event: PointerEvent): void {
  if (!wrap.value?.contains(event.target as Node)) close(false)
}

function compact(): void {
  close(true)
  emit("compact")
}

watch(open, async (isOpen) => {
  if (!isOpen) {
    document.removeEventListener("pointerdown", onPointerDown)
    return
  }
  document.addEventListener("pointerdown", onPointerDown)
  await nextTick()
  panel.value?.focus()
})

onBeforeUnmount(() => document.removeEventListener("pointerdown", onPointerDown))
</script>

<template>
  <div ref="wrap" class="usage" @keydown.escape="close(true)">
    <button ref="trigger" type="button" class="trigger" aria-haspopup="dialog" :aria-expanded="open" :aria-controls="open ? id : undefined" :aria-label="label" :title="label" @click="open = !open">
      <span v-if="used !== null && ratio === null">{{ format.compact(used) }}</span>
      <span v-else class="track gauge">
        <span class="fill" :class="{ high: (ratio ?? 0) >= 0.7, full: (ratio ?? 0) >= 0.9 }" :style="{ width: `${Math.min(1, ratio ?? 0) * 100}%` }" />
      </span>
    </button>

    <div v-if="open" :id="id" ref="panel" class="panel" role="dialog" :aria-label="t('remote.usage')" tabindex="-1">
      <h3>{{ t("remote.usage") }}</h3>
      <div class="headline">
        <template v-if="used === null">{{ t("remote.usage.waiting") }}</template>
        <template v-else-if="limit && ratio !== null">
          <span>{{ t("remote.usage.used", { percent: format.percent(ratio) }) }}</span>
          <span class="figure">{{ format.compact(used) }} / {{ format.compact(limit) }}</span>
        </template>
        <template v-else>{{ t("remote.usage.usedTokens", { tokens: format.compact(used) }) }}</template>
      </div>
      <div v-if="used !== null && limit" class="track" aria-hidden="true">
        <span v-for="part in parts" :key="part.key" class="part" :class="part.key" :style="{ width: `${(part.tokens / Math.max(limit, used)) * 100}%` }" />
      </div>
      <dl v-if="parts.length > 0" class="rows">
        <div v-for="part in parts" :key="part.key">
          <dt><span class="swatch" :class="part.key" aria-hidden="true" />{{ part.label }}</dt>
          <dd>{{ format.integer(part.tokens) }}</dd>
          <dd v-if="limit" class="share">{{ format.percent(part.tokens / limit) }}</dd>
        </div>
        <div v-if="free !== null && limit">
          <dt><span class="swatch" aria-hidden="true" />{{ t("remote.usage.free") }}</dt>
          <dd>{{ format.integer(free) }}</dd>
          <dd class="share">{{ format.percent(free / limit) }}</dd>
        </div>
      </dl>
      <p v-if="used !== null && !limit" class="note">{{ t("remote.usage.noLimit") }}</p>

      <template v-if="facts.answers.size > 0">
        <h4>{{ partial ? t("remote.usage.sessionPartial") : t("remote.usage.session") }}</h4>
        <dl class="rows">
          <div v-for="row in totals" :key="row.label">
            <dt>{{ row.label }}</dt>
            <dd>{{ row.value }}</dd>
          </div>
        </dl>
      </template>

      <div class="foot">
        <p class="note">{{ compacted }}</p>
        <AppButton size="sm" :disabled="disabled || used === null" :title="t('remote.usage.compactTitle')" @click="compact">{{ t("remote.usage.compact") }}</AppButton>
      </div>
    </div>
  </div>
</template>

<style scoped>
.usage {
  position: relative;
  flex-shrink: 0;
}

.trigger {
  display: grid;
  place-items: center;
  min-width: 40px;
  height: 28px;
  padding: 0 var(--space-2);
  border: 0;
  border-radius: var(--radius-control);
  background: transparent;
  color: var(--text-secondary);
  font: inherit;
  font-size: var(--text-xs);
  font-variant-numeric: tabular-nums;
  cursor: pointer;
  transition: background var(--duration-fast) var(--ease);
}

.trigger:hover,
.trigger[aria-expanded="true"] {
  background: var(--hover);
}

.track {
  display: flex;
  gap: 1px;
  height: 6px;
  overflow: hidden;
  border-radius: var(--radius-full);
  background: var(--bar-track);
}

.gauge {
  width: 28px;
  box-shadow: inset 0 0 0 1px var(--border-strong);
}

.fill {
  border-radius: var(--radius-full);
  background: var(--bar-fill);
}

.fill.high {
  background: var(--bar-high);
}

.fill.full {
  background: var(--bar-full);
}

.panel {
  position: absolute;
  right: 0;
  bottom: calc(100% + 6px);
  z-index: 20;
  display: flex;
  flex-direction: column;
  gap: var(--space-3);
  width: min(360px, calc(100vw - 32px));
  max-height: min(560px, calc(100dvh - 160px));
  padding: var(--space-4);
  overflow-y: auto;
  border: 1px solid var(--border);
  border-radius: var(--radius-lg);
  background: var(--surface);
  color: var(--text);
  box-shadow: var(--shadow-lg);
  font-size: var(--text-sm);
  white-space: normal;
}

.panel:focus {
  outline: none;
}

h3,
h4,
.rows,
.rows dd,
.note {
  margin: 0;
}

h3,
h4 {
  font-size: var(--text-sm);
  font-weight: var(--weight-semibold);
}

h4 {
  padding-top: var(--space-3);
  border-top: 1px solid var(--border);
}

.headline {
  display: flex;
  justify-content: space-between;
  gap: var(--space-3);
}

.figure {
  color: var(--muted);
  font-variant-numeric: tabular-nums;
}

.part.cacheRead,
.swatch.cacheRead {
  background: var(--chart-input);
}

.part.cacheWrite,
.swatch.cacheWrite {
  background: var(--series-other);
}

.part.input,
.swatch.input {
  background: var(--chart-input-soft);
}

.rows {
  display: flex;
  flex-direction: column;
  gap: 6px;
}

.rows > div {
  display: flex;
  align-items: center;
  gap: var(--space-3);
}

.rows dt {
  display: flex;
  align-items: center;
  gap: var(--space-2);
  flex: 1;
  min-width: 0;
  color: var(--text-secondary);
}

.rows dd {
  font-variant-numeric: tabular-nums;
}

.rows .share {
  min-width: 52px;
  color: var(--muted);
  text-align: right;
}

.swatch {
  width: 10px;
  height: 10px;
  flex-shrink: 0;
  border-radius: 3px;
  background: var(--bar-track);
}

.note {
  color: var(--muted);
  font-size: var(--text-xs);
}

.foot {
  display: flex;
  align-items: center;
  justify-content: space-between;
  gap: var(--space-3);
}

@media (pointer: coarse) {
  .trigger {
    min-width: 44px;
    height: 40px;
  }
}
</style>
