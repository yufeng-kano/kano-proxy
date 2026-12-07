<script setup lang="ts">
/**
 * One account's request-edit switches (docs/providers.md § Request edits):
 * Remove fast mode, Hide Claude Code identity and Keep prompt cache for 1
 * hour, each a labelled checkbox and nothing under it. The same set in the
 * Edit account, custom endpoint and CLI provider dialogs (docs/admin-ui.md
 * § Providers page).
 *
 * Presentational: the dialog that owns it keeps the values and writes them
 * with its own Save, so a change only travels back up through `change`.
 */
import { useI18n } from "@/i18n"
import type { RequestEdits } from "@/types"

defineProps<{
  stripFastMode: boolean
  stripClaudeCodeLine: boolean
  forceCacheTtl1h: boolean
  /** False hides the switch: the provider never forwards fast mode. */
  offerFastMode: boolean
  /** False hides the switch: the upstream never reads Anthropic cache markers. */
  offerCache: boolean
  busy?: boolean
}>()

const emit = defineEmits<{ change: [patch: Partial<RequestEdits>] }>()

const { t } = useI18n()
</script>

<template>
  <div class="switches">
    <label v-if="offerFastMode" class="check">
      <input
        type="checkbox"
        :checked="stripFastMode"
        :disabled="busy"
        @change="emit('change', { strip_fast_mode: ($event.target as HTMLInputElement).checked })"
      />
      <span class="check-title">{{ t("providers.edits.fastMode") }}</span>
    </label>
    <label class="check">
      <input
        type="checkbox"
        :checked="stripClaudeCodeLine"
        :disabled="busy"
        @change="
          emit('change', { strip_claude_code_line: ($event.target as HTMLInputElement).checked })
        "
      />
      <span class="check-title">{{ t("providers.edits.line") }}</span>
    </label>
    <label v-if="offerCache" class="check">
      <input
        type="checkbox"
        :checked="forceCacheTtl1h"
        :disabled="busy"
        @change="emit('change', { force_cache_ttl_1h: ($event.target as HTMLInputElement).checked })"
      />
      <span class="check-title">{{ t("providers.edits.cache") }}</span>
    </label>
  </div>
</template>

<style scoped>
.switches {
  display: grid;
  gap: var(--space-3);
}

.check {
  display: flex;
  align-items: center;
  gap: var(--space-3);
  cursor: pointer;
}

.check input {
  flex-shrink: 0;
  width: 16px;
  height: 16px;
  margin: 0;
  accent-color: var(--accent);
}

.check input:disabled,
.check:has(input:disabled) {
  cursor: progress;
}

/* A setting, not the dialog's subject: one step under its title. */
.check-title {
  font-size: var(--text-sm);
  font-weight: var(--weight-medium);
}
</style>
