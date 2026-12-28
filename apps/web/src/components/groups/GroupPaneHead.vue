<script setup lang="ts">
/**
 * The way back from what the group dialog's pane shows, in reach at any scroll
 * depth. Beside the list only the picker needs one (`always`).
 */
import ActionIcon from "@/components/ui/ActionIcon.vue"
import AppButton from "@/components/ui/AppButton.vue"
import { useI18n } from "@/i18n"

defineProps<{ title: string; always?: boolean }>()
const emit = defineEmits<{ back: [] }>()

const { t } = useI18n()
</script>

<template>
  <header class="pane-head" :class="{ always }">
    <div class="pane-bar">
      <AppButton icon-only size="sm" variant="ghost" :label="t('groups.dialog.back')" @click="emit('back')">
        <template #icon><ActionIcon name="chevron-left" /></template>
      </AppButton>
      <h3 class="pane-title">{{ title }}</h3>
    </div>
    <slot />
  </header>
</template>

<style scoped>
.pane-head {
  position: sticky;
  top: 0;
  z-index: 1;
  display: none;
  background: var(--surface);
  border-bottom: 1px solid var(--border);
}

.pane-head.always {
  display: block;
}

.pane-bar {
  display: flex;
  align-items: center;
  gap: var(--space-2);
  padding: var(--space-2) var(--space-5) var(--space-2) var(--space-3);
}

.pane-title {
  min-width: 0;
  margin: 0;
  overflow: hidden;
  text-overflow: ellipsis;
  white-space: nowrap;
  font-size: var(--text-sm);
  font-weight: var(--weight-semibold);
}

@media (max-width: 767px) {
  .pane-head {
    display: block;
  }
}

@media (pointer: coarse) {
  .pane-head :deep(.btn) {
    width: 40px;
    min-height: 40px;
  }
}
</style>
