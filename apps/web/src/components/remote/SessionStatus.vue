<script setup lang="ts">
/**
 * A Remote Control session's status as a glyph. Each status has its own shape,
 * so it never rests on color (docs/admin-ui.md § Accessibility floor), and the
 * word is always there: beside the glyph, or as its tooltip and accessible name.
 */
import { computed } from "vue"
import Spinner from "@/components/ui/Spinner.vue"
import { useI18n, type MessageKey } from "@/i18n"

const props = defineProps<{
  status: string
  /** Print the word beside the glyph. */
  labelled?: boolean
}>()

const { t } = useI18n()

const LABELS: Record<string, MessageKey> = {
  ready: "remote.status.ready",
  working: "remote.status.working",
  attention: "remote.status.attention",
  waiting: "remote.status.waiting",
  local: "remote.status.local",
  starting: "remote.status.starting",
  offline: "remote.status.offline",
}

const label = computed(() => t(LABELS[props.status] ?? "remote.status.starting"))
</script>

<template>
  <span class="status" :class="status" :title="labelled ? undefined : label">
    <Spinner v-if="status === 'working'" :size="12" />
    <svg v-else viewBox="0 0 12 12" aria-hidden="true">
      <circle v-if="status === 'ready'" cx="6" cy="6" r="3.5" class="solid" />
      <template v-else-if="status === 'attention'">
        <circle cx="6" cy="6" r="6" class="solid" />
        <path d="M6 3v3.5M6 8.9v.1" class="mark" />
      </template>
      <path v-else-if="status === 'offline'" d="M3 3l6 6M9 3l-6 6" />
      <path v-else d="M2 6h.01M6 6h.01M10 6h.01" class="dots" />
    </svg>
    <span :class="{ 'sr-only': !labelled }">{{ label }}</span>
  </span>
</template>

<style scoped>
.status {
  position: relative;
  display: inline-flex;
  align-items: center;
  gap: 6px;
  flex-shrink: 0;
  color: var(--muted);
  white-space: nowrap;
}

svg {
  width: 12px;
  height: 12px;
  flex-shrink: 0;
  fill: none;
  stroke: currentColor;
  stroke-width: 1.5;
  stroke-linecap: round;
}

.solid {
  fill: currentColor;
  stroke: none;
}

.mark {
  stroke: var(--surface);
}

.dots {
  stroke-width: 2.4;
}

.ready svg {
  color: var(--ok);
}

.attention {
  color: var(--warn);
  font-weight: var(--weight-medium);
}
</style>
