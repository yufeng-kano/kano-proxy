<script setup lang="ts">
/**
 * One CLI provider's settings, in a dialog (docs/admin-ui.md § CLI section):
 * the display name and, when the provider has its internal account row, the
 * same request-edit switches and custom request fields a custom endpoint has.
 *
 * One footer Save writes the rename first, then only the request fields that
 * changed. A rename that lands while the request write fails keeps the dialog
 * open with its baseline moved, so a retry patches the request fields instead
 * of renaming again — the same rule as the custom endpoint dialog.
 */
import { computed, reactive, ref } from "vue"
import { useI18n } from "@/i18n"
import { renameCliProvider, updateAccountEdits } from "@/services/api"
import type { CliProvider, RequestBodyFields, RequestEdits } from "@/types"
import RequestBodyEditor from "@/components/providers/RequestBodyEditor.vue"
import RequestEditSwitches from "@/components/providers/RequestEditSwitches.vue"
import { parseRequestBodyDraft } from "@/components/providers/requestBody"
import { requestEditSnapshot, requestEditsPatch } from "@/components/providers/requestEdits"
import AppButton from "@/components/ui/AppButton.vue"
import Banner from "@/components/ui/Banner.vue"
import FormField from "@/components/ui/FormField.vue"
import Modal from "@/components/ui/Modal.vue"
import TextInput from "@/components/ui/TextInput.vue"

const props = defineProps<{ provider: CliProvider }>()

const emit = defineEmits<{ close: []; saved: [] }>()

const { t } = useI18n()

const name = ref(props.provider.name)
/** The stored name — a retry after a partial save must not rename again. */
const baselineName = ref(props.provider.name)

const baselineEdits = ref<RequestEdits>(requestEditSnapshot(props.provider))
const switches = reactive({
  strip_fast_mode: props.provider.strip_fast_mode,
  strip_claude_code_line: props.provider.strip_claude_code_line,
  force_cache_ttl_1h: props.provider.force_cache_ttl_1h,
})

function formatBody(body: RequestBodyFields | null | undefined): string {
  return body ? JSON.stringify(body, null, 2) : ""
}

const draft = ref(formatBody(baselineEdits.value.request_body))
const parsed = computed(() => parseRequestBodyDraft(draft.value))

/** The format decides which switches exist; a hidden one is never written. */
const cacheAvailable = computed(() => props.provider.format === "anthropic")
const requestAvailable = computed(() => !!props.provider.account_id)

const requestValues = computed<RequestEdits>(() => ({
  strip_fast_mode: switches.strip_fast_mode,
  strip_claude_code_line: switches.strip_claude_code_line,
  force_cache_ttl_1h: cacheAvailable.value ? switches.force_cache_ttl_1h : false,
  request_body: parsed.value.ok ? parsed.value.value : baselineEdits.value.request_body,
}))

const saving = ref(false)
const error = ref<string | null>(null)

function onSwitch(patch: Partial<RequestEdits>) {
  if (patch.strip_fast_mode !== undefined) switches.strip_fast_mode = patch.strip_fast_mode
  if (patch.strip_claude_code_line !== undefined) {
    switches.strip_claude_code_line = patch.strip_claude_code_line
  }
  if (patch.force_cache_ttl_1h !== undefined) switches.force_cache_ttl_1h = patch.force_cache_ttl_1h
}

function applyStoredEdits(stored: RequestEdits) {
  baselineEdits.value = requestEditSnapshot(stored)
  switches.strip_fast_mode = stored.strip_fast_mode
  switches.strip_claude_code_line = stored.strip_claude_code_line
  switches.force_cache_ttl_1h = stored.force_cache_ttl_1h
  draft.value = formatBody(stored.request_body)
}

async function submit() {
  if (saving.value) return
  error.value = null
  const trimmed = name.value.trim()
  if (!trimmed) return
  if (requestAvailable.value && !parsed.value.ok) {
    error.value = t("custom.error.requestDraft")
    return
  }

  saving.value = true
  const renamed = trimmed !== baselineName.value
  try {
    if (renamed) {
      await renameCliProvider(props.provider.id, trimmed)
      baselineName.value = trimmed
    }
  } catch {
    error.value = t("cli.error.rename")
    saving.value = false
    return
  }

  let requestFailed = false
  if (requestAvailable.value) {
    const patch = requestEditsPatch(baselineEdits.value, requestValues.value, {
      fastMode: true,
      cache: cacheAvailable.value,
    })
    if (Object.keys(patch).length > 0) {
      try {
        applyStoredEdits(
          await updateAccountEdits(props.provider.slug, props.provider.account_id!, patch),
        )
      } catch {
        requestFailed = true
      }
    }
  }

  saving.value = false
  // The list refreshes even on a partial save: the rename is stored either way,
  // and the retry must see it.
  emit("saved")
  if (requestFailed) {
    error.value = t("cli.error.saveEdits")
    return
  }
  emit("close")
}
</script>

<template>
  <Modal :title="t('cli.edit.title')" @close="emit('close')">
    <div class="body">
      <FormField v-slot="field" :label="t('cli.rename.label')">
        <TextInput
          :id="field.id"
          v-model="name"
          :described-by="field.describedBy"
          :disabled="saving"
        />
      </FormField>

      <!-- A provider without its internal account row has nowhere to store
           request edits, so it gets no section rather than dead controls
           (docs/admin-ui.md § CLI section). -->
      <div v-if="requestAvailable" class="request-section">
        <RequestEditSwitches
          :strip-fast-mode="switches.strip_fast_mode"
          :strip-claude-code-line="switches.strip_claude_code_line"
          :fast-mode-hint="t('providers.edits.fastModeHintEndpoint')"
          :line-hint="t('providers.edits.lineHintEndpoint')"
          :force-cache-ttl1h="switches.force_cache_ttl_1h"
          :cache-hint="cacheAvailable ? t('providers.edits.cacheHintEndpoint') : undefined"
          :busy="saving"
          @change="onSwitch"
        />
        <RequestBodyEditor
          embedded
          :draft="draft"
          :busy="saving"
          @update:draft="draft = $event"
        />
      </div>

      <Banner v-if="error" tone="error">{{ error }}</Banner>
    </div>

    <template #footer>
      <AppButton variant="ghost" :disabled="saving" @click="emit('close')">
        {{ t("action.cancel") }}
      </AppButton>
      <AppButton
        variant="primary"
        :loading="saving"
        :disabled="!name.trim()"
        @click="submit"
      >
        {{ t("action.save") }}
      </AppButton>
    </template>
  </Modal>
</template>

<style scoped>
.body {
  display: flex;
  flex-direction: column;
  gap: var(--space-4);
}

/* One hairline, no second card: the request edits are this provider's
   settings, not a nested surface (docs/admin-ui.md § Design restraint). */
.request-section {
  display: grid;
  gap: var(--space-3);
  padding-top: var(--space-4);
  border-top: 1px solid var(--border);
}
</style>
