<script setup lang="ts">
/** A borderless icon button; `label` is its accessible name and its tooltip. */
import RemoteIcon from "@/components/remote/RemoteIcon.vue"

defineProps<{ label: string; path?: string }>()
</script>

<template>
  <button type="button" class="icon-button" :aria-label="label" :title="label">
    <RemoteIcon :path="path"><slot /></RemoteIcon>
  </button>
</template>

<style scoped>
.icon-button {
  display: grid;
  place-items: center;
  width: 32px;
  height: 32px;
  flex-shrink: 0;
  padding: 0;
  border: 0;
  border-radius: var(--radius-control);
  background: transparent;
  color: var(--text-secondary);
  cursor: pointer;
  transition:
    background var(--duration-fast) var(--ease),
    color var(--duration-fast) var(--ease);
}

.icon-button:hover:not(:disabled) {
  background: var(--hover);
  color: var(--text);
}

.icon-button:disabled {
  color: var(--faint);
  cursor: default;
}

@media (pointer: coarse) {
  .icon-button {
    width: 40px;
    height: 40px;
  }
}
</style>
