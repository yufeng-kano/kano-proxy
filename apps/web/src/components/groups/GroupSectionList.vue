<script setup lang="ts">
/** The group dialog's list: General, then the group's models. */
import ActionIcon from "@/components/ui/ActionIcon.vue"
import AppButton from "@/components/ui/AppButton.vue"
import { useI18n } from "@/i18n"
import type { ModelRow } from "@/services/groupTargets"

defineProps<{
  models: ModelRow[]
  selected: "general" | number
  /** General needs the user. */
  generalFlagged: boolean
  /** The models that need the user, by uid. */
  flagged: Set<number>
}>()
const emit = defineEmits<{ open: ["general" | number]; add: [] }>()

const { t } = useI18n()
</script>

<template>
  <nav :aria-label="t('groups.dialog.sectionsLabel')">
    <button
      type="button"
      class="item"
      :class="{ active: selected === 'general' }"
      :aria-current="selected === 'general' ? 'true' : undefined"
      @click="emit('open', 'general')"
    >
      <span class="item-text">
        <span class="item-name">{{ t("groups.dialog.generalLabel") }}</span>
      </span>
      <span v-if="generalFlagged" class="item-dot">
        <span class="sr-only">{{ t("groups.dialog.needsAttention") }}</span>
      </span>
      <ActionIcon name="chevron-right" class="item-chevron" />
    </button>

    <div class="list-head">
      <h3 class="list-title">{{ t("groups.dialog.modelsLabel") }}</h3>
      <AppButton
        icon-only
        size="sm"
        variant="ghost"
        :label="t('groups.dialog.addModel')"
        @click="emit('add')"
      >
        <template #icon><ActionIcon name="plus" /></template>
      </AppButton>
    </div>

    <button
      v-for="model in models"
      :key="model.uid"
      type="button"
      class="item"
      :class="{ active: selected === model.uid }"
      :aria-current="selected === model.uid ? 'true' : undefined"
      @click="emit('open', model.uid)"
    >
      <span class="item-text">
        <span v-if="model.name.trim()" class="item-name mono" :title="model.name">{{ model.name }}</span>
        <span v-else class="item-name">{{ t("groups.dialog.newModel") }}</span>
        <!-- Where the name goes first, and how many it can fall back to. -->
        <span v-if="model.targets.length" class="item-sub">
          <span class="item-target" :title="model.targets[0]!.model">{{ model.targets[0]!.model }}</span>
          <span v-if="model.targets.length > 1" class="tabular">+{{ model.targets.length - 1 }}</span>
        </span>
        <span v-else class="item-sub">{{ t("groups.dialog.targetsEmpty") }}</span>
      </span>
      <span v-if="flagged.has(model.uid)" class="item-dot">
        <span class="sr-only">{{ t("groups.dialog.needsAttention") }}</span>
      </span>
      <ActionIcon name="chevron-right" class="item-chevron" />
    </button>
  </nav>
</template>

<style scoped>
nav {
  display: flex;
  flex-direction: column;
  gap: 2px;
  min-height: 0;
  padding: var(--space-2);
  overflow-y: auto;
  overscroll-behavior: contain;
  background: var(--surface-2);
  border-right: 1px solid var(--border);
}

.list-head {
  display: flex;
  align-items: center;
  justify-content: space-between;
  flex-shrink: 0;
  padding: var(--space-3) 0 var(--space-1) var(--space-2);
}

.list-title {
  margin: 0;
  color: var(--text-secondary);
  font-size: var(--text-xs);
  font-weight: var(--weight-medium);
}

.item {
  display: flex;
  align-items: center;
  gap: var(--space-2);
  flex-shrink: 0;
  width: 100%;
  min-height: 34px;
  padding: var(--space-2);
  border: none;
  border-radius: var(--radius-sm);
  background: transparent;
  color: var(--text-secondary);
  font: inherit;
  text-align: left;
  cursor: pointer;
  transition: background var(--duration-fast) var(--ease);
}

.item:hover {
  background: var(--hover);
}

.item-text {
  display: grid;
  flex: 1;
  gap: 2px;
  min-width: 0;
}

.item-name,
.item-target {
  min-width: 0;
  overflow: hidden;
  text-overflow: ellipsis;
  white-space: nowrap;
}

.item-name {
  font-size: var(--text-sm);
}

.item-name.mono {
  font-size: var(--text-xs);
}

/* Fill and a weight step, like the Settings dialog's list: never colour alone. */
.item.active {
  background: var(--hover);
  color: var(--text);
}

.item.active .item-name {
  font-weight: var(--weight-semibold);
}

.item-sub {
  display: flex;
  gap: var(--space-2);
  min-width: 0;
  color: var(--muted);
  font-size: var(--text-2xs);
}

.item-dot {
  flex-shrink: 0;
  width: 8px;
  height: 8px;
  border-radius: var(--radius-full);
  background: var(--warn);
}

.item-chevron {
  display: none;
  flex-shrink: 0;
  width: 16px;
  height: 16px;
  color: var(--faint);
}

@media (max-width: 767px) {
  nav {
    background: var(--surface);
    border-right: none;
  }

  .item {
    min-height: 52px;
    padding: var(--space-2) var(--space-3);
  }

  /* Nothing is open yet, so no row reads as selected. */
  .item.active {
    background: transparent;
  }

  .item.active .item-name {
    font-weight: inherit;
  }

  .item-name,
  .item-name.mono {
    color: var(--text);
    font-size: var(--text-base);
  }

  .item-sub {
    font-size: var(--text-xs);
  }

  .item-chevron {
    display: block;
  }

  .list-head {
    padding-left: var(--space-3);
  }
}

@media (pointer: coarse) {
  .list-head :deep(.btn) {
    width: 40px;
    min-height: 40px;
  }
}
</style>
