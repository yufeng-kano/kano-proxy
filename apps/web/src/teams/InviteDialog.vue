<script setup lang="ts">
/**
 * Invite one person (docs/teams.md § HTTP `POST /api/team/invites`).
 *
 * Nothing is handed back to carry: the invitation shows up in the invited
 * person's own Team page, so the dialog closes and the members table gains the
 * pending row.
 */
import { computed, ref } from "vue"
import AppButton from "@/components/ui/AppButton.vue"
import Banner from "@/components/ui/Banner.vue"
import FormField from "@/components/ui/FormField.vue"
import Modal from "@/components/ui/Modal.vue"
import TextInput from "@/components/ui/TextInput.vue"
import { teamCopy as copy } from "../i18n/copy"
import { createInvite } from "./client"

const props = defineProps<{
  /** Taken before an await; answers false once the signed-in account moved on. */
  capture: () => () => boolean
}>()

const emit = defineEmits<{ close: []; saved: [] }>()

const email = ref("")
const saving = ref(false)
const error = ref("")

const ready = computed(() => email.value.trim().length > 0)

async function submit() {
  if (saving.value || !ready.value) return
  const fresh = props.capture()
  saving.value = true
  error.value = ""
  try {
    await createInvite(email.value.trim())
    if (!fresh()) return
    emit("saved")
    emit("close")
  } catch (e) {
    if (fresh()) error.value = e instanceof Error ? e.message : copy.inviteFailed
  } finally {
    if (fresh()) saving.value = false
  }
}
</script>

<template>
  <Modal :title="copy.invite" size="sm" @close="emit('close')">
    <div class="body">
      <FormField v-slot="field" :label="copy.inviteEmail">
        <TextInput
          :id="field.id"
          v-model="email"
          type="text"
          inputmode="email"
          autocomplete="email"
          :described-by="field.describedBy"
          :disabled="saving"
          @enter="submit"
        />
      </FormField>

      <Banner v-if="error" tone="error">{{ error }}</Banner>
    </div>

    <template #footer>
      <AppButton variant="ghost" :disabled="saving" @click="emit('close')">{{ copy.cancel }}</AppButton>
      <AppButton variant="primary" :disabled="!ready" :loading="saving" @click="submit">{{ copy.createInvite }}</AppButton>
    </template>
  </Modal>
</template>

<style scoped>
.body {
  display: flex;
  flex-direction: column;
  gap: var(--space-4);
}
</style>
