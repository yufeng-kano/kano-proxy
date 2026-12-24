<script setup lang="ts">
/**
 * One connected account's settings, in a dialog (docs/admin-ui.md § Providers
 * page): its display name, its request-edit switches and, on Codex, the
 * credit opt-in. The row's pencil opens it, so the list never grows when the
 * section's gate opens — the same rule as a custom endpoint.
 *
 * The name field is prefilled from `custom_label`, never from the resolved
 * label: seeding it with the upstream email would leave no way to say "clear
 * it". The upstream identity is the placeholder instead, so what a blank name
 * falls back to is in view before saving.
 *
 * One footer Save sends only what changed, in one PATCH, and hands the stored
 * answer up.
 */
import { computed, reactive, ref } from "vue"
import RequestEditSwitches from "@/components/providers/RequestEditSwitches.vue"
import { requestEditSnapshot, requestEditsPatch } from "@/components/providers/requestEdits"
import AppButton from "@/components/ui/AppButton.vue"
import Banner from "@/components/ui/Banner.vue"
import FormField from "@/components/ui/FormField.vue"
import Modal from "@/components/ui/Modal.vue"
import TextInput from "@/components/ui/TextInput.vue"
import { useI18n } from "@/i18n"
import { updateAccountSettings } from "@/services/api"
import type { AccountSettings, CodexCredits, ProviderAccount, ProviderId, RequestEdits } from "@/types"

const props = defineProps<{
  provider: ProviderId
  account: ProviderAccount
  /** Upstream email/username — what a blank name falls back to. */
  identity: string
}>()

const emit = defineEmits<{
  close: []
  /** The stored values, and whether the row needs a re-read to show them all. */
  saved: [settings: AccountSettings, reload: boolean]
}>()

const { t } = useI18n()

/** Matches the server's ceiling, so a too-long name fails here, not on save. */
const MAX_LENGTH = 64

const name = ref(props.account.custom_label ?? "")
const allowCredits = ref(props.account.allow_credits)
const switches = reactive({
  strip_fast_mode: props.account.strip_fast_mode,
  strip_claude_code_line: props.account.strip_claude_code_line,
  force_cache_ttl_1h: props.account.force_cache_ttl_1h,
})

/**
 * What the provider can act on (docs/providers.md § Request edits): Grok and
 * Antigravity never forward fast mode, and only Claude Code reads Anthropic
 * cache markers. A switch that is not offered is never sent.
 */
const offerFastMode = computed(() => ["claude-code", "codex", "opencode-go"].includes(props.provider))
const offerCache = computed(() => props.provider === "claude-code")

/**
 * The credit opt-in, only where there are credits to spend. An opted-in row
 * keeps it after its balance runs out, so the choice can always be undone.
 */
const offerCredits = computed(() => {
  if (props.provider !== "codex") return false
  const credits = props.account.account?.credits as CodexCredits | undefined
  return !!credits?.has_credits || !!credits?.unlimited || props.account.allow_credits
})

const saving = ref(false)
const error = ref<string | null>(null)
const fieldError = ref<string | null>(null)

function onSwitch(patch: Partial<RequestEdits>) {
  Object.assign(switches, patch)
}

async function submit() {
  if (saving.value) return
  fieldError.value = null
  error.value = null
  const trimmed = name.value.trim()
  // Characters, not UTF-16 units, as the server counts them.
  if ([...trimmed].length > MAX_LENGTH) {
    fieldError.value = t("providers.edit.tooLong")
    return
  }

  const patch: Partial<AccountSettings> = requestEditsPatch(
    requestEditSnapshot({ ...props.account, request_body: null }),
    { ...switches, request_body: null },
    { fastMode: offerFastMode.value, cache: offerCache.value },
  )
  const labelChanged = trimmed !== (props.account.custom_label ?? "")
  // Blank clears it: the row goes back to the upstream identity.
  if (labelChanged) patch.custom_label = trimmed || null
  const creditsChanged = offerCredits.value && allowCredits.value !== props.account.allow_credits
  if (creditsChanged) patch.allow_credits = allowCredits.value
  if (Object.keys(patch).length === 0) {
    emit("close")
    return
  }

  saving.value = true
  try {
    const stored = await updateAccountSettings(props.provider, props.account.id, patch)
    // A new name changes the resolved label, and credits change the status,
    // so those two need the row read again; the switches are all on the answer.
    emit("saved", stored, labelChanged || creditsChanged)
    emit("close")
  } catch {
    error.value = t("providers.error.save")
  } finally {
    saving.value = false
  }
}
</script>

<template>
  <!-- Not closable mid-save: the dialog hands the stored answer up, and an
       unmounted component's emit is dropped. -->
  <Modal :title="t('providers.edit.title')" size="sm" @close="!saving && emit('close')">
    <div class="body">
      <FormField v-slot="field" :label="t('providers.edit.name')" :error="fieldError ?? undefined">
        <TextInput
          :id="field.id"
          v-model="name"
          :placeholder="identity"
          :described-by="field.describedBy"
          :invalid="field.invalid"
          :disabled="saving"
          @enter="submit"
        />
      </FormField>

      <div class="group" role="group" :aria-labelledby="`requests-${account.id}`">
        <span :id="`requests-${account.id}`" class="group-label">{{ t("providers.edit.requests") }}</span>
        <RequestEditSwitches
          :strip-fast-mode="switches.strip_fast_mode"
          :strip-claude-code-line="switches.strip_claude_code_line"
          :force-cache-ttl1h="switches.force_cache_ttl_1h"
          :offer-fast-mode="offerFastMode"
          :offer-cache="offerCache"
          :busy="saving"
          @change="onSwitch"
        />
      </div>

      <div v-if="offerCredits" class="group" role="group" :aria-labelledby="`credits-${account.id}`">
        <span :id="`credits-${account.id}`" class="group-label">{{ t("providers.account.credits") }}</span>
        <label class="check">
          <input v-model="allowCredits" type="checkbox" :disabled="saving" />
          <span class="check-title">{{ t("providers.account.allowCredits") }}</span>
        </label>
      </div>

      <Banner v-if="error" tone="error">{{ error }}</Banner>
    </div>

    <template #footer>
      <AppButton variant="ghost" :disabled="saving" @click="emit('close')">
        {{ t("action.cancel") }}
      </AppButton>
      <AppButton variant="primary" :loading="saving" @click="submit">
        {{ t("providers.edit.save") }}
      </AppButton>
    </template>
  </Modal>
</template>

<style scoped>
.body {
  display: flex;
  flex-direction: column;
  gap: var(--space-5);
}

.group {
  display: grid;
  gap: var(--space-3);
}

.group-label {
  color: var(--text-secondary);
  font-size: var(--text-xs);
  font-weight: var(--weight-semibold);
}

/* The same checkbox row as the request-edit switches above it. */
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

.check:has(input:disabled) {
  cursor: progress;
}

.check-title {
  font-size: var(--text-sm);
  font-weight: var(--weight-medium);
}
</style>
