<script setup lang="ts">
/**
 * The choice Claude Code is asking for, as rows to press instead of terminal
 * keys (docs/remote-control.md § Dialogs). Every word is the terminal's own.
 * A press sends the option's index; the CLI moves the real marker there and
 * confirms, so the rows stay locked until the relay reports what came of it.
 */
import { onBeforeUnmount, ref, watch } from "vue"
import AppButton from "@/components/ui/AppButton.vue"
import Spinner from "@/components/ui/Spinner.vue"
import { useI18n } from "@/i18n"
import type { RemoteDialog } from "@/types"

const props = defineProps<{ dialog: RemoteDialog; disabled: boolean }>()
const emit = defineEmits<{ choose: [number]; cancel: [] }>()

const { t } = useI18n()

/** Past the CLI's own limit for an answer, so an unlocked row can never race one still walking. */
const ANSWER_TIMEOUT_MS = 11_000

const pending = ref<number | null>(null)
let timer: number | undefined

function release(): void {
  window.clearTimeout(timer)
  pending.value = null
}

function choose(index: number): void {
  if (props.disabled || pending.value !== null || !props.dialog.options[index]) return
  pending.value = index
  timer = window.setTimeout(release, ANSWER_TIMEOUT_MS)
  emit("choose", index)
}

/** The number in front of an option chooses it, as in the terminal. */
function onKeydown(event: KeyboardEvent): void {
  if (event.metaKey || event.ctrlKey || event.altKey || !/^[1-9]$/.test(event.key)) return
  event.preventDefault()
  choose(Number(event.key) - 1)
}

// A new dialog, or a text field that Enter must not submit empty: the answer is over.
watch([() => props.dialog.id, () => props.dialog.input], release)
onBeforeUnmount(release)
</script>

<template>
  <section class="dialog" :aria-label="t('remote.dialog')" @keydown="onKeydown">
    <p class="sr-only" role="status">{{ dialog.question ?? dialog.title ?? t("remote.dialog") }}</p>
    <h3 v-if="dialog.title" class="title">{{ dialog.title }}</h3>
    <pre v-if="dialog.body.length > 0" class="body" tabindex="0" :aria-label="dialog.title ?? t('remote.dialog')">{{ dialog.body.join("\n") }}</pre>
    <p v-if="dialog.clipped" class="note">{{ t("remote.dialog.clipped") }}</p>
    <p v-if="dialog.question" class="question">{{ dialog.question }}</p>
    <ol class="options">
      <li v-for="(option, index) in dialog.options" :key="index">
        <button
          type="button"
          class="option"
          :class="{ marked: index === (pending ?? dialog.selected) }"
          :aria-current="index === dialog.selected ? 'true' : undefined"
          :disabled="disabled || pending !== null"
          @click="choose(index)"
        >
          <span class="number" aria-hidden="true">
            <Spinner v-if="pending === index" :size="12" />
            <template v-else>{{ index + 1 }}</template>
          </span>
          <span class="text">
            <span>{{ option.label }}</span>
            <span v-if="option.detail" class="detail">{{ option.detail }}</span>
          </span>
        </button>
      </li>
    </ol>
    <p v-if="dialog.input" class="note">{{ t("remote.dialog.input") }}</p>
    <div v-if="dialog.cancel" class="foot">
      <AppButton variant="ghost" size="sm" :disabled="disabled || pending !== null" @click="emit('cancel')">{{ t("remote.dialog.cancel") }}</AppButton>
    </div>
  </section>
</template>

<style scoped>
/* Scrolls as a whole on a short window, so the options are always reachable. */
.dialog {
  display: flex;
  flex-direction: column;
  gap: var(--space-3);
  max-height: min(560px, 60dvh);
  padding: var(--space-4);
  overflow-y: auto;
  overscroll-behavior: contain;
  border: 1px solid var(--border-strong);
  border-radius: var(--radius-lg);
  background: var(--surface);
  box-shadow: var(--shadow);
}

.title,
.question,
.note {
  margin: 0;
  overflow-wrap: anywhere;
}

.title,
.question {
  font-size: var(--text-base);
  font-weight: var(--weight-semibold);
}

.body {
  flex-shrink: 0;
  max-height: min(220px, 24dvh);
  margin: 0;
  padding: var(--space-3);
  overflow: auto;
  border-radius: var(--radius-control);
  background: var(--code-bg);
  color: var(--text-secondary);
  font-family: var(--mono);
  font-size: var(--text-xs);
  line-height: 1.5;
  white-space: pre-wrap;
  overflow-wrap: anywhere;
}

.body:focus-visible {
  outline-offset: -2px;
}

.note {
  color: var(--warn);
  font-size: var(--text-sm);
}

.options {
  display: flex;
  flex-direction: column;
  gap: var(--space-1);
  margin: 0;
  padding: 0;
  list-style: none;
}

.option {
  display: flex;
  align-items: flex-start;
  gap: var(--space-3);
  width: 100%;
  padding: var(--space-2);
  border: 1px solid var(--border);
  border-radius: var(--radius-control);
  background: transparent;
  color: var(--text);
  font: inherit;
  font-size: var(--text-sm);
  line-height: 20px;
  text-align: left;
  cursor: pointer;
  transition: background var(--duration-fast) var(--ease);
}

.option:hover:not(:disabled),
.option.marked {
  background: var(--hover);
}

.option.marked {
  border-color: var(--border-strong);
  font-weight: var(--weight-medium);
}

.option:disabled {
  color: var(--muted);
  cursor: default;
}

.number {
  display: grid;
  place-items: center;
  flex-shrink: 0;
  min-width: 20px;
  height: 20px;
  border: 1px solid var(--border-strong);
  border-radius: var(--radius-xs);
  background: var(--surface);
  color: var(--text-secondary);
  font-size: var(--text-2xs);
  font-variant-numeric: tabular-nums;
}

.text {
  display: flex;
  flex-direction: column;
  min-width: 0;
  overflow-wrap: anywhere;
}

.detail {
  color: var(--muted);
  font-size: var(--text-xs);
  font-weight: var(--weight-normal);
}

.foot {
  display: flex;
  justify-content: flex-end;
}

@media (pointer: coarse) {
  .option {
    padding-block: var(--space-3);
  }
}
</style>
