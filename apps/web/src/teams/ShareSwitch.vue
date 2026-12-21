<script setup lang="ts">
/**
 * The sharing switch (docs/teams.md § Web "The sharing switch"): a native
 * checkbox with `role="switch"` whose visible label never changes; the track
 * and `aria-checked` carry the state. While a write is in flight a click or
 * Space is cancelled, which a native checkbox needs because `aria-disabled`
 * does not stop it toggling. The parent owns the state: `change` asks for
 * the new one, and the box is put back if the parent keeps the old.
 */
import { nextTick } from "vue"
import Spinner from "@/components/ui/Spinner.vue"

const props = defineProps<{
  checked: boolean
  busy: boolean
  /** The visible label. */
  label: string
  /** The accessible name; it contains the visible label. */
  name: string
}>()

const emit = defineEmits<{ change: [on: boolean] }>()

function onClick(event: MouseEvent) {
  if (props.busy) event.preventDefault()
}

async function onChange(event: Event) {
  const input = event.target as HTMLInputElement
  emit("change", input.checked)
  await nextTick()
  input.checked = props.checked
}
</script>

<template>
  <label class="share-switch" :class="{ on: checked }">
    <input
      class="input"
      type="checkbox"
      role="switch"
      :checked="checked"
      :aria-label="name"
      :aria-busy="busy || undefined"
      @click="onClick"
      @change="onChange"
    />
    <span class="track" aria-hidden="true">
      <span class="thumb"><Spinner v-if="busy" :size="10" /></span>
    </span>
    <span class="text">{{ label }}</span>
  </label>
</template>

<style scoped>
.share-switch {
  position: relative;
  display: inline-flex;
  align-items: center;
  gap: var(--space-2);
  min-height: 34px;
  cursor: pointer;
  user-select: none;
}

/* The box covers the whole control, so the label is part of the hit area. */
.input {
  position: absolute;
  inset: 0;
  width: 100%;
  height: 100%;
  margin: 0;
  opacity: 0;
  cursor: inherit;
}

.track {
  position: relative;
  flex: none;
  box-sizing: border-box;
  width: 32px;
  height: 18px;
  border: 1.5px solid var(--muted);
  border-radius: var(--radius-full);
  background: var(--surface);
  transition: background var(--duration-fast) var(--ease), border-color var(--duration-fast) var(--ease);
}

.thumb {
  position: absolute;
  top: 50%;
  left: 2px;
  display: grid;
  place-items: center;
  width: 12px;
  height: 12px;
  border-radius: var(--radius-full);
  background: var(--muted);
  color: var(--surface);
  transform: translateY(-50%);
  transition: left var(--duration-fast) var(--ease), background var(--duration-fast) var(--ease);
}

.on .track {
  border-color: var(--accent);
  background: var(--accent);
}

.on .thumb {
  left: 15px;
  background: var(--accent-fg);
  color: var(--accent);
}

.input:focus-visible + .track {
  outline: 2px solid var(--ring-border);
  outline-offset: 2px;
}

.text {
  font-size: var(--text-xs);
  font-weight: var(--weight-medium);
  color: var(--text);
}

@media (pointer: coarse) {
  .share-switch {
    min-height: 40px;
  }
}

@media (prefers-reduced-motion: reduce) {
  .track,
  .thumb {
    transition: none;
  }
}
</style>
