<script setup lang="ts">
/** The session's terminal screen, with the keys a phone keyboard does not have. */
import { computed, nextTick, ref, watch } from "vue"
import RemoteIcon from "@/components/remote/RemoteIcon.vue"
import RemoteIconButton from "@/components/remote/RemoteIconButton.vue"
import { useI18n } from "@/i18n"

const props = defineProps<{
  screen: string
  disabled: boolean
  /** Claude Code asks for something that only the terminal can answer. */
  answering: boolean
}>()
const emit = defineEmits<{ key: [string]; hide: [] }>()

const { t } = useI18n()

const terminalEl = ref<HTMLElement | null>(null)

const keyButtons = computed(() => [
  { key: "up", label: t("remote.key.up"), glyph: "M8 13V3M4 7l4-4 4 4" },
  { key: "down", label: t("remote.key.down"), glyph: "M8 3v10M4 9l4 4 4-4" },
  { key: "enter", label: t("remote.key.enter") },
  { key: "escape", label: t("remote.key.escape") },
  { key: "y", label: t("remote.key.y") },
  { key: "n", label: t("remote.key.n") },
  { key: "space", label: t("remote.key.space") },
  { key: "ctrl-c", label: t("remote.key.ctrl-c") },
])

// The dialog sits at the foot of the screen: open there and follow it, unless
// the user has scrolled up to read. Runs before the DOM update, so the element
// still has the height the user was looking at.
watch(
  () => props.screen,
  () => {
    const el = terminalEl.value
    if (el && el.scrollHeight - el.scrollTop - el.clientHeight > 40) return
    void nextTick(() => terminalEl.value?.scrollTo({ top: terminalEl.value.scrollHeight }))
  },
  { immediate: true },
)
</script>

<template>
  <section class="terminal" :aria-label="t('remote.terminal')">
    <div class="terminal-head">
      <span>{{ answering ? t("remote.permission") : t("remote.terminal") }}</span>
      <RemoteIconButton class="collapse" :label="t('remote.terminalHide')" path="M3.5 6L8 10.5 12.5 6" @click="emit('hide')" />
    </div>
    <pre ref="terminalEl" class="terminal-screen" tabindex="0" :aria-label="t('remote.terminal')">{{ screen.trimEnd() }}</pre>
    <div class="terminal-keys" role="group" :aria-label="t('remote.terminalKeys')">
      <button
        v-for="button in keyButtons"
        :key="button.key"
        type="button"
        class="key"
        :disabled="disabled"
        :aria-label="button.glyph ? button.label : undefined"
        :title="button.glyph ? button.label : undefined"
        @click="emit('key', button.key)"
      >
        <RemoteIcon v-if="button.glyph" :path="button.glyph" />
        <template v-else>{{ button.label }}</template>
      </button>
    </div>
  </section>
</template>

<style scoped>
.terminal {
  overflow: hidden;
  border: 1px solid var(--border-strong);
  border-radius: var(--radius-lg);
  background: var(--code-bg);
  color: var(--text);
}

.terminal-head {
  display: flex;
  align-items: center;
  justify-content: space-between;
  padding: var(--space-1) var(--space-1) 0 var(--space-4);
  color: var(--muted);
  font-size: var(--text-xs);
  font-weight: var(--weight-medium);
}

.terminal-head .collapse:hover:not(:disabled) {
  background: var(--border);
}

.terminal-screen {
  max-height: min(260px, 32dvh);
  margin: 0;
  padding: var(--space-1) var(--space-4) var(--space-3);
  overflow: auto;
  overscroll-behavior: contain;
  font-family: var(--mono);
  font-size: var(--text-2xs);
  line-height: 1.4;
  scrollbar-color: var(--muted) transparent;
}

.terminal-screen:focus-visible {
  outline-offset: -2px;
}

.terminal-keys {
  display: flex;
  flex-wrap: wrap;
  gap: 6px;
  padding: var(--space-2) var(--space-3);
  border-top: 1px solid var(--border-strong);
}

.key {
  display: grid;
  place-items: center;
  min-width: 32px;
  height: 28px;
  padding: 0 var(--space-2);
  border: 1px solid var(--border-strong);
  border-radius: var(--radius-sm);
  background: transparent;
  color: var(--text);
  font-family: var(--mono);
  font-size: var(--text-xs);
  cursor: pointer;
  transition: background var(--duration-fast) var(--ease);
}

.key:hover:not(:disabled) {
  background: var(--border);
}

.key:disabled {
  color: var(--muted);
  opacity: 0.6;
  cursor: default;
}

.key .icon {
  width: 14px;
  height: 14px;
}

@media (max-width: 860px) {
  .terminal-keys {
    display: grid;
    grid-template-columns: repeat(4, 1fr);
  }
}

@media (pointer: coarse) {
  .key {
    min-width: 40px;
    height: 40px;
  }
}
</style>
