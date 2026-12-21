<script setup lang="ts">
/** A cap's fill as a small meter; the words beside it carry the amounts. */
import { computed } from "vue"

const props = defineProps<{ percent: number; label: string }>()

/* Same escalation as the core's UsageBar: on a ceiling, fuller is worse. */
const level = computed(() => (props.percent >= 90 ? "full" : props.percent >= 70 ? "high" : ""))
</script>

<template>
  <span class="track" role="meter" :aria-valuenow="percent" aria-valuemin="0" aria-valuemax="100" :aria-label="label">
    <span class="fill" :class="level" :style="{ width: `${percent}%` }" />
  </span>
</template>

<style scoped>
.track {
  display: inline-block;
  flex-shrink: 0;
  width: 32px;
  height: 4px;
  border-radius: var(--radius-full);
  background: var(--bar-track);
  overflow: hidden;
}

.fill {
  display: block;
  height: 100%;
  border-radius: var(--radius-full);
  background: var(--bar-fill);
}

.fill.high {
  background: var(--bar-high);
}

.fill.full {
  background: var(--bar-full);
}
</style>
