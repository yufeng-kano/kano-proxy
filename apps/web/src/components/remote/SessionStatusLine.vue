<script setup lang="ts">
/** Under the prompt box: the session's status, permission mode, model and context use. */
import { computed } from "vue"
import ContextUsage from "@/components/remote/ContextUsage.vue"
import RemoteIcon from "@/components/remote/RemoteIcon.vue"
import SessionStatus from "@/components/remote/SessionStatus.vue"
import ListPicker from "@/components/ui/ListPicker.vue"
import { useI18n } from "@/i18n"
import { PERMISSION_MODE_KEY, type SessionFacts } from "@/services/remoteControl"
import type { RemoteSession } from "@/types"

const props = defineProps<{
  session: RemoteSession | null
  status: string
  queued: number
  facts: SessionFacts
  truncated: boolean
  disabled: boolean
}>()
const emit = defineEmits<{ nextMode: []; command: [string] }>()

const { t, format } = useI18n()

const models = computed(() => props.session?.models ?? [])

const modelOptions = computed(() =>
  models.value.map((item) => ({
    key: item.name,
    label: item.name,
    meta: item.context_window ? t("remote.model.limit", { tokens: format.compact(item.context_window) }) : null,
  })),
)

const contextLimit = computed(() => models.value.find((item) => item.name === props.facts.model)?.context_window ?? null)

/** The footer's mode is the live one; the session file only has the last turn's. */
const permissionMode = computed(() => props.session?.permission_mode ?? props.facts.permissionMode)

const modeLabel = computed(() => {
  const mode = permissionMode.value
  if (!mode) return t("remote.mode.unknown")
  const key = PERMISSION_MODE_KEY[mode]
  return key ? t(key) : mode
})
</script>

<template>
  <div class="line">
    <SessionStatus :status="status" labelled />
    <!-- In a dialog Shift+Tab can approve the request, so it is not offered there. -->
    <button
      type="button"
      class="mode"
      :disabled="disabled || status === 'attention'"
      :aria-label="`${modeLabel}. ${t('remote.mode.next')}`"
      :title="t('remote.mode.next')"
      @click="emit('nextMode')"
    >
      {{ modeLabel }}
      <RemoteIcon path="M3 6.5h9.5L10 4M13 9.5H3.5L6 12" />
    </button>
    <span v-if="queued > 0">{{ t("remote.queued", { count: queued }) }}</span>
    <span class="tools">
      <ListPicker
        v-if="modelOptions.length > 0"
        quiet
        align="end"
        :options="modelOptions"
        :model-value="facts.model ?? ''"
        :placeholder="facts.model ?? t('remote.model')"
        :label="t('remote.model')"
        :disabled="disabled"
        @update:model-value="(name) => emit('command', `/model ${name}`)"
      >
        <template #header><p class="picker-note">{{ t("remote.model.saved") }}</p></template>
      </ListPicker>
      <span v-else-if="facts.model" class="model" :title="facts.model">{{ facts.model }}</span>
      <ContextUsage :facts="facts" :limit="contextLimit" :partial="truncated" :disabled="disabled" @compact="emit('command', '/compact')" />
    </span>
  </div>
</template>

<style scoped>
.line {
  display: flex;
  flex-wrap: wrap;
  align-items: center;
  gap: 0 var(--space-3);
  min-height: 28px;
  padding: 0 0 0 var(--space-2);
  color: var(--muted);
  font-size: var(--text-xs);
  white-space: nowrap;
}

.mode {
  display: inline-flex;
  align-items: center;
  gap: var(--space-1);
  height: 28px;
  padding: 0 var(--space-2);
  border: 0;
  border-radius: var(--radius-control);
  background: transparent;
  color: var(--text-secondary);
  font: inherit;
  font-size: var(--text-xs);
  cursor: pointer;
  transition: background var(--duration-fast) var(--ease);
}

.mode:hover:not(:disabled) {
  background: var(--hover);
  color: var(--text);
}

.mode:disabled {
  color: var(--faint);
  cursor: default;
}

.mode .icon {
  width: 14px;
  height: 14px;
}

.tools {
  display: flex;
  align-items: center;
  min-width: 0;
  margin-left: auto;
}

.picker-note {
  margin: 0;
  padding: var(--space-1);
  color: var(--muted);
  font-size: var(--text-xs);
}

.model {
  min-width: 0;
  overflow: hidden;
  color: var(--text-secondary);
  text-overflow: ellipsis;
}

@media (max-width: 860px) {
  .line {
    gap: 0 var(--space-1);
  }

  /* A long model name is cut to stay on the row; only a row too full for that wraps. */
  .tools {
    flex: 1 1 140px;
    justify-content: flex-end;
  }

  /* The composer or the offline line already says these; the glyph is enough. */
  .line > :is(.ready, .working, .offline) :deep(span:last-child) {
    position: absolute;
    width: 1px;
    height: 1px;
    overflow: hidden;
    clip-path: inset(50%);
  }
}

@media (pointer: coarse) {
  .mode {
    height: 40px;
  }
}
</style>
