<script setup lang="ts">
/** The Remote Control page's stroked glyph frame. Always decorative: the control names itself. */
defineProps<{ path?: string }>()
</script>

<template>
  <svg class="icon" viewBox="0 0 16 16" aria-hidden="true">
    <slot><path :d="path" /></slot>
  </svg>
</template>

<style scoped>
.icon {
  width: 16px;
  height: 16px;
  flex-shrink: 0;
  fill: none;
  stroke: currentColor;
  stroke-width: 1.5;
  stroke-linecap: round;
  stroke-linejoin: round;
}
</style>
