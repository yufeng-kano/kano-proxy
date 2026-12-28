<script setup lang="ts">
/** The prompt box: Enter sends and Shift+Enter adds a line, except on an on-screen keyboard. */
import { nextTick, ref, watch } from "vue"
import RemoteIconButton from "@/components/remote/RemoteIconButton.vue"
import { useI18n } from "@/i18n"

const props = defineProps<{ disabled: boolean; working: boolean; onScreenKeyboard: boolean }>()
const emit = defineEmits<{ send: []; interrupt: [] }>()
const draft = defineModel<string>({ required: true })

const { t } = useI18n()

const inputEl = ref<HTMLTextAreaElement | null>(null)

/** Safari ends a composition before its Enter keydown arrives; keyCode 229 still marks it. */
function onComposerKeydown(event: KeyboardEvent): void {
  // An on-screen keyboard has no Shift+Enter, so its Enter is the only way to add a line.
  if (props.onScreenKeyboard) return
  if (event.key === "Enter" && !event.shiftKey && !event.isComposing && event.keyCode !== 229) {
    event.preventDefault()
    emit("send")
  }
}

// The composer grows with its text; CSS caps it.
watch(draft, () => {
  void nextTick(() => {
    const el = inputEl.value
    if (!el) return
    el.style.height = "auto"
    el.style.height = `${el.scrollHeight}px`
  })
})
</script>

<template>
  <form :class="{ disabled }" @submit.prevent="emit('send')">
    <textarea
      ref="inputEl"
      v-model="draft"
      rows="1"
      :placeholder="t('remote.placeholder')"
      :aria-label="t('remote.placeholder')"
      :disabled="disabled"
      @keydown="onComposerKeydown"
    />
    <RemoteIconButton v-if="working" :disabled="disabled" :label="t('remote.interrupt')" @click="emit('interrupt')">
      <rect x="4" y="4" width="8" height="8" rx="1.5" fill="currentColor" />
    </RemoteIconButton>
    <RemoteIconButton type="submit" class="send" :disabled="disabled || !draft.trim()" :label="t('remote.send')" path="M8 13V3M4 7l4-4 4 4" />
  </form>
</template>

<style scoped>
form {
  display: flex;
  align-items: flex-end;
  gap: var(--space-1);
  padding: 6px;
  border: 1px solid var(--border-strong);
  border-radius: var(--radius-lg);
  background: var(--surface);
  box-shadow: var(--shadow);
  transition: border-color var(--duration-fast) var(--ease);
}

form:focus-within {
  border-color: var(--ring-border);
}

form.disabled {
  background: transparent;
  box-shadow: none;
}

textarea {
  flex: 1;
  min-width: 0;
  max-height: 200px;
  padding: 6px var(--space-1);
  border: 0;
  background: transparent;
  color: var(--text);
  font-size: var(--text-base);
  line-height: 20px;
  resize: none;
  /* The composer's own border is the focus indicator. */
  outline: none;
}

textarea::placeholder {
  color: var(--faint);
  opacity: 1;
}

form .send:not(:disabled),
form .send:hover:not(:disabled) {
  background: var(--accent);
  color: var(--accent-fg);
}

form .send:hover:not(:disabled) {
  background: var(--accent-hover);
}

@media (pointer: coarse) {
  /* 16px so iOS Safari does not zoom the page on focus. */
  textarea {
    padding-block: 10px;
    font-size: var(--text-md);
  }
}
</style>
