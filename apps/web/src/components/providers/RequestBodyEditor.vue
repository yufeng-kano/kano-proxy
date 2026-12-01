<script setup lang="ts">
/**
 * Per-account JSON editor for custom request fields (docs/providers.md § Request
 * edits, docs/admin-ui.md § Providers page). Offered on custom endpoints and CLI
 * providers (both OpenAI and Anthropic formats).
 *
 * Presentational: whoever owns the provider's data writes the change through
 * `PATCH /api/providers/:slug/accounts/:account_id`, and `busy` covers that write.
 *
 * `embedded` is the dialog's mode: the parent owns the draft string through
 * `v-model:draft`, the local Save / Clear buttons are gone (the dialog's one
 * footer button saves both tabs), and the JSON validation still runs here so a
 * malformed draft is named at the field.
 */
import { computed, ref, useId, watch } from "vue"
import AppButton from "@/components/ui/AppButton.vue"
import { useI18n } from "@/i18n"
import type { RequestBodyFields } from "@/types"
import {
  parseRequestBodyDraft,
  requestBodyDocsHref,
  SESSION_ID_TEMPLATE_VAR,
} from "./requestBody"

const props = withDefaults(
  defineProps<{
    value?: RequestBodyFields | null
    busy?: boolean
    /** The dialog's mode: the parent owns the draft and there is no local Save. */
    embedded?: boolean
    /** The parent-owned draft, as the raw textarea string (`v-model:draft`). */
    draft?: string
  }>(),
  { value: null, busy: false, embedded: false, draft: undefined },
)

const emit = defineEmits<{
  save: [value: RequestBodyFields | null]
  "update:draft": [value: string]
}>()

const { t, locale } = useI18n()
const inputId = useId()
const errorId = useId()
const hintId = useId()
const textareaRef = ref<HTMLTextAreaElement | null>(null)

function formatBody(body: RequestBodyFields | null | undefined): string {
  return body ? JSON.stringify(body, null, 2) : ""
}

function canonical(body: RequestBodyFields | null | undefined): string {
  return body ? JSON.stringify(body) : ""
}

const storedValue = computed(() => props.value ?? null)
const localDraft = ref(formatBody(storedValue.value))

/**
 * One draft in both modes: standalone writes the local ref, embedded hands the
 * string up. `draft !== undefined` rather than truthiness — an empty draft is a
 * value the parent has.
 */
const draft = computed({
  get: () => (props.draft !== undefined ? props.draft : localDraft.value),
  set: (next: string) => {
    if (props.draft !== undefined) emit("update:draft", next)
    else localDraft.value = next
  },
})

watch(storedValue, (next) => {
  // Embedded keeps the parent's draft: replacing what the user is typing from a
  // background poll would undo it.
  if (props.embedded) return
  localDraft.value = formatBody(next)
})

const docsHref = computed(() => requestBodyDocsHref(locale.value))

const parsed = computed(() => parseRequestBodyDraft(draft.value))

const errorText = computed(() => {
  if (parsed.value.ok) return null
  if (parsed.value.code === "not_object") return t("providers.edits.bodyNotObject")
  if (parsed.value.code === "too_large") return t("providers.edits.bodyTooLarge")
  return t("providers.edits.bodyInvalidJson")
})

const dirty = computed(() => {
  if (!parsed.value.ok) return draft.value.trim() !== formatBody(storedValue.value).trim()
  return canonical(parsed.value.value) !== canonical(storedValue.value)
})

const describedBy = computed(() => (errorText.value ? `${errorId} ${hintId}` : hintId))

function insertSessionId() {
  const el = textareaRef.value
  if (!el) {
    draft.value = `${draft.value}${SESSION_ID_TEMPLATE_VAR}`
    return
  }
  const start = el.selectionStart ?? draft.value.length
  const end = el.selectionEnd ?? start
  draft.value = `${draft.value.slice(0, start)}${SESSION_ID_TEMPLATE_VAR}${draft.value.slice(end)}`
  const caret = start + SESSION_ID_TEMPLATE_VAR.length
  requestAnimationFrame(() => {
    el.focus()
    el.setSelectionRange(caret, caret)
  })
}

function onSave() {
  if (props.busy || !parsed.value.ok || !dirty.value) return
  emit("save", parsed.value.value)
}

function onClear() {
  if (props.busy) return
  draft.value = ""
  if (storedValue.value !== null) {
    emit("save", null)
  }
}
</script>

<template>
  <div class="body-editor">
    <div class="head">
      <label :for="inputId" class="title">{{ t("providers.edits.body") }}</label>
      <!-- Plain anchor: /docs/ is the static docs site, outside the SPA router. -->
      <a class="docs-link" :href="docsHref" target="_blank" rel="noopener">
        {{ t("providers.edits.bodyDocs") }}
      </a>
    </div>

    <p :id="hintId" class="hint">{{ t("providers.edits.bodyHint") }}</p>

    <textarea
      :id="inputId"
      ref="textareaRef"
      v-model="draft"
      class="textarea"
      :class="{ invalid: !!errorText }"
      rows="4"
      spellcheck="false"
      autocomplete="off"
      :placeholder="t('providers.edits.bodyPlaceholder')"
      :disabled="busy"
      :aria-invalid="!!errorText || undefined"
      :aria-describedby="describedBy"
    />

    <p v-if="errorText" :id="errorId" class="error" role="alert">{{ errorText }}</p>

    <div class="footer">
      <button
        type="button"
        class="var-chip"
        :disabled="busy"
        @click="insertSessionId"
      >
        {{ t("providers.edits.bodyInsertSession") }}
      </button>

      <div v-if="!embedded" class="actions">
        <AppButton
          v-if="value !== null || draft.trim().length > 0"
          size="sm"
          variant="ghost"
          :disabled="busy"
          @click="onClear"
        >
          {{ t("providers.edits.bodyClear") }}
        </AppButton>
        <AppButton
          size="sm"
          variant="secondary"
          :disabled="busy || !dirty || !parsed.ok"
          :loading="busy"
          @click="onSave"
        >
          {{ t("providers.edits.bodySave") }}
        </AppButton>
      </div>
    </div>
  </div>
</template>

<style scoped>
.body-editor {
  display: grid;
  gap: var(--space-2);
  padding-top: var(--space-3);
  border-top: 1px solid var(--border);
}

.head {
  display: flex;
  align-items: baseline;
  justify-content: space-between;
  flex-wrap: wrap;
  gap: var(--space-2);
}

.title {
  font-size: var(--text-sm);
  font-weight: var(--weight-medium);
  color: var(--text);
}

.docs-link {
  font-size: var(--text-xs);
  color: var(--accent);
  text-decoration: underline;
  text-underline-offset: 2px;
}

.docs-link:hover {
  color: var(--text);
}

.hint {
  margin: 0;
  color: var(--muted);
  font-size: var(--text-xs);
  line-height: 1.5;
}

.textarea {
  width: 100%;
  min-width: 0;
  min-height: 84px;
  padding: var(--space-2) var(--space-3);
  border: 1px solid var(--border-strong);
  border-radius: var(--radius-control);
  background: var(--surface);
  color: var(--text);
  font-family: var(--mono);
  font-size: var(--text-xs);
  line-height: 1.6;
  resize: vertical;
  outline: none;
  transition:
    border-color var(--duration-fast) var(--ease),
    box-shadow var(--duration-fast) var(--ease);
}

.textarea::placeholder {
  color: var(--faint);
}

.textarea:focus {
  border-color: var(--ring-border);
  box-shadow: var(--ring);
  outline: none;
}

.textarea:disabled {
  background: var(--surface-2);
  color: var(--muted);
  cursor: not-allowed;
}

.textarea.invalid {
  border-color: var(--danger-border);
}

.textarea.invalid:focus {
  border-color: var(--danger);
}

.error {
  margin: 0;
  color: var(--danger);
  font-size: var(--text-xs);
}

.footer {
  display: flex;
  align-items: center;
  justify-content: space-between;
  flex-wrap: wrap;
  gap: var(--space-2);
}

.var-chip {
  padding: 3px var(--space-2);
  border: 1px solid var(--border-strong);
  border-radius: var(--radius-control);
  background: var(--surface);
  color: var(--text-secondary);
  font-family: var(--mono);
  font-size: var(--text-2xs);
  cursor: pointer;
}

.var-chip:hover:not(:disabled) {
  border-color: var(--accent);
  color: var(--text);
}

.var-chip:disabled {
  opacity: 0.5;
  cursor: not-allowed;
}

.actions {
  display: flex;
  align-items: center;
  gap: var(--space-2);
  margin-left: auto;
}

@media (pointer: coarse) {
  .textarea {
    font-size: var(--text-base);
  }
}
</style>
