<!-- A plain block for the exported type: a second `<script setup>` would be
     dropped (docs/admin-ui.md § Component primitives). -->
<script lang="ts">
export interface CopyItem {
  key: string
  label: string
  value: string
  /** `false` for a read-only line in body text, such as how to send the key. */
  copy?: boolean
}
</script>

<script setup lang="ts">
/**
 * Values a client copies, behind one icon: the trigger is the link glyph alone,
 * and a press opens a small panel with each value in full beside its own copy
 * button (docs/admin-ui.md § Copy popover). It is for values copied
 * now and then — base URLs — that would otherwise hold a whole row of a page
 * for a job done once per client.
 *
 * Not modal, like the Logs Columns panel: Escape or a press outside closes it,
 * focus moves into the panel on open and back to the trigger on Escape. It
 * hangs in the flow under its trigger rather than being teleported, because it
 * lives in the page header, which does not clip.
 */
import { nextTick, onBeforeUnmount, ref, useId, watch } from "vue"
import { useI18n } from "@/i18n"
import ActionIcon from "./ActionIcon.vue"
import AppButton from "./AppButton.vue"
import { TOUCH, useBackLayer } from "@/services/backLayers"

defineProps<{
  /** The trigger's accessible name and tooltip, and the panel's name. */
  label: string
  items: CopyItem[]
}>()

const emit = defineEmits<{ error: [string] }>()

const { t } = useI18n()
const id = useId()
const open = ref(false)
useBackLayer(() => open.value, () => close(true), TOUCH)
const copiedKey = ref<string | null>(null)
const wrap = ref<HTMLElement | null>(null)
const panel = ref<HTMLElement | null>(null)
let copyTimer: number | undefined

function close(refocus: boolean) {
  if (!open.value) return
  open.value = false
  if (refocus) wrap.value?.querySelector<HTMLElement>("button")?.focus()
}

/* Pointer down rather than click, as ActionMenu: a panel that survives until
   mouseup reads as lagging behind the press that dismissed it. */
function onPointerDown(event: PointerEvent) {
  if (!wrap.value?.contains(event.target as Node)) close(false)
}

watch(open, async (isOpen) => {
  if (!isOpen) {
    document.removeEventListener("pointerdown", onPointerDown)
    return
  }
  document.addEventListener("pointerdown", onPointerDown)
  await nextTick()
  panel.value?.querySelector<HTMLElement>("button")?.focus()
})

onBeforeUnmount(() => {
  document.removeEventListener("pointerdown", onPointerDown)
  window.clearTimeout(copyTimer)
})

async function copy(item: CopyItem) {
  try {
    await navigator.clipboard.writeText(item.value)
    copiedKey.value = item.key
    window.clearTimeout(copyTimer)
    copyTimer = window.setTimeout(() => {
      if (copiedKey.value === item.key) copiedKey.value = null
    }, 1600)
  } catch {
    emit("error", t("state.copyFailed"))
  }
}
</script>

<template>
  <div ref="wrap" class="copy-popover" @keydown.escape="close(true)">
    <!-- Bordered, not ghost: it is a header control beside others, and on
         Groups the page's one action (docs/admin-ui.md § Copy popover). -->
    <AppButton
      icon-only
      :label="label"
      aria-haspopup="dialog"
      :aria-expanded="open ? 'true' : 'false'"
      :aria-controls="open ? id : undefined"
      @click="open = !open"
    >
      <template #icon><ActionIcon name="link" /></template>
    </AppButton>

    <div v-if="open" :id="id" ref="panel" class="panel" role="dialog" :aria-label="label">
      <ul class="items">
        <li v-for="item in items" :key="item.key" class="item">
          <span class="item-label">{{ item.label }}</span>
          <code v-if="item.copy !== false" class="mono item-value">{{ item.value }}</code>
          <span v-else class="item-text">{{ item.value }}</span>
          <AppButton
            v-if="item.copy !== false"
            icon-only
            size="sm"
            variant="ghost"
            :label="t('action.copyValue', { value: item.value })"
            @click="copy(item)"
          >
            <template #icon><ActionIcon :name="copiedKey === item.key ? 'check' : 'copy'" /></template>
          </AppButton>
        </li>
      </ul>
    </div>

    <span class="sr-only" role="status" aria-live="polite">
      {{ copiedKey ? t("action.copied") : "" }}
    </span>
  </div>
</template>

<style scoped>
.copy-popover {
  position: relative;
}

/* Hangs from the trigger's right edge, since the trigger sits at the end of
   the header row, and never runs wider than the content column. */
.panel {
  position: absolute;
  top: calc(100% + 6px);
  right: 0;
  z-index: 20;
  width: max-content;
  max-width: min(560px, calc(100vw - 2 * var(--page-gutter, var(--space-2))));
  padding: var(--space-2) var(--space-2) var(--space-2) var(--space-3);
  border: 1px solid var(--border);
  border-radius: var(--radius);
  background: var(--surface);
  box-shadow: var(--shadow-lg);
  animation: panel-in var(--duration) var(--ease-enter);
}

/* One grid for every row, so the values line up whatever their labels. */
.items {
  display: grid;
  grid-template-columns: auto minmax(0, 1fr) auto;
  align-items: center;
  column-gap: var(--space-3);
  row-gap: var(--space-1);
  margin: 0;
  padding: 0;
  list-style: none;
}

.item {
  display: grid;
  grid-column: 1 / -1;
  grid-template-columns: subgrid;
  align-items: center;
  min-height: 28px;
}

.item-label {
  font-size: var(--text-2xs);
  font-weight: var(--weight-semibold);
  text-transform: uppercase;
  letter-spacing: var(--tracking-wide);
  color: var(--muted);
  white-space: nowrap;
}

/* The whole value, wrapped rather than cut: showing it is the panel's job. */
.item-value {
  min-width: 0;
  overflow-wrap: anywhere;
  font-size: var(--text-xs);
  color: var(--text);
}

.item-text {
  grid-column: 2 / -1;
  font-size: var(--text-xs);
  color: var(--text-secondary);
}

/* A phone has no width to spare beside the value: each label takes a line of
   its own above it, so the URL wraps as little as it can. */
@media (max-width: 640px) {
  .items {
    grid-template-columns: minmax(0, 1fr) auto;
  }

  .item-label,
  .item-text {
    grid-column: 1 / -1;
  }

  .item-label {
    margin-top: var(--space-1);
  }
}

@keyframes panel-in {
  from {
    opacity: 0;
    transform: translateY(-4px);
  }
  to {
    opacity: 1;
    transform: none;
  }
}
</style>
