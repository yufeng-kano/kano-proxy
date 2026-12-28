<script setup lang="ts">
/** The group itself: its name, where clients point, how it launches. */
import { computed } from "vue"
import FormField from "@/components/ui/FormField.vue"
import TextInput from "@/components/ui/TextInput.vue"
import { accountName, type TargetAccounts } from "@/composables/useTargetAccounts"
import { useI18n } from "@/i18n"
import { groupBaseUrls } from "@/services/api"
import type { LaunchSettings } from "@/types"

defineProps<{
  accounts: TargetAccounts
  nameError: string | null
  slugError: string | null
  /** What the stored MCP account was called at the last read. */
  mcpAccountLabel: string | null
  /** Only the group the CLI launches Claude Code on reads the launch settings. */
  showLaunch: boolean
}>()
const emit = defineEmits<{ submit: [] }>()

const name = defineModel<string>("name", { required: true })
const slug = defineModel<string>("slug", { required: true })
const mcpAccountId = defineModel<string>("mcpAccountId", { required: true })
const launch = defineModel<LaunchSettings>("launch", { required: true })

const { t } = useI18n()

/**
 * The two live base URLs the typed slug produces — updated as the user types,
 * so the field answers "where will clients point" before Save. A blank slug
 * previews with a placeholder token rather than a broken URL.
 */
const endpointPreview = computed(() => {
  const value = slug.value.trim() || "<slug>"
  const urls = groupBaseUrls(value)
  return [
    { label: "OpenAI", url: urls.openai },
    { label: "Anthropic", url: urls.anthropic },
  ]
})
</script>

<template>
  <div>
    <FormField v-slot="field" :label="t('groups.dialog.nameLabel')" :error="nameError ?? undefined">
      <TextInput
        :id="field.id"
        v-model="name"
        :placeholder="t('groups.dialog.namePlaceholder')"
        :described-by="field.describedBy"
        :invalid="field.invalid"
        @enter="emit('submit')"
      />
    </FormField>

    <div class="slug">
      <FormField v-slot="field" :label="t('groups.dialog.slugLabel')" :error="slugError ?? undefined">
        <TextInput
          :id="field.id"
          v-model="slug"
          mono
          autocapitalize="off"
          spellcheck="false"
          :placeholder="t('groups.dialog.slugPlaceholder')"
          :described-by="field.describedBy"
          :invalid="field.invalid"
          @enter="emit('submit')"
        />
      </FormField>
      <!-- The URLs the slug produces, live as the user types — wire values,
           not copy, so they render the same in every locale. -->
      <dl class="endpoints">
        <div v-for="entry in endpointPreview" :key="entry.label" class="endpoint">
          <dt>{{ entry.label }}</dt>
          <dd class="mono">{{ entry.url }}</dd>
        </div>
      </dl>
    </div>

    <!-- Whose claude.ai connectors this group's Claude Code launches get. Own
         accounts only: a shared row's connectors are its owner's mail and files. -->
    <FormField v-slot="field" :label="t('groups.dialog.mcpLabel')">
      <select :id="field.id" v-model="mcpAccountId" class="select" :aria-describedby="field.describedBy">
        <option value="">{{ t("groups.dialog.mcpNone") }}</option>
        <option
          v-if="mcpAccountId && !accounts.mcpAccounts.value.some((a) => a.id === mcpAccountId)"
          :value="mcpAccountId"
        >
          {{ mcpAccountLabel || mcpAccountId }}
        </option>
        <option v-for="account in accounts.mcpAccounts.value" :key="account.id" :value="account.id">
          {{ accountName(account) }}
        </option>
      </select>
    </FormField>

    <fieldset v-if="showLaunch" class="launch">
      <legend>{{ t("groups.dialog.launchLabel") }}</legend>
      <label class="check">
        <input v-model="launch.chrome" type="checkbox" />
        <span>{{ t("groups.dialog.launchChrome") }}</span>
      </label>
      <label class="check">
        <input v-model="launch.remote_control" type="checkbox" />
        <span>{{ t("groups.dialog.launchRemoteControl") }}</span>
      </label>
      <label class="check">
        <input v-model="launch.separate_model" type="checkbox" />
        <span>{{ t("groups.dialog.launchSeparateModel") }}</span>
      </label>
    </fieldset>
  </div>
</template>

<style scoped>
.slug {
  display: grid;
  gap: var(--space-3);
}

.endpoints {
  display: grid;
  gap: var(--space-1);
  margin: 0;
  font-size: var(--text-xs);
}

.endpoint {
  display: grid;
  grid-template-columns: 72px minmax(0, 1fr);
  align-items: baseline;
}

.endpoint dt {
  color: var(--text-secondary);
}

.endpoint dd {
  margin: 0;
  font-size: var(--text-xs);
  overflow-wrap: anywhere;
}

/* A field like the ones above it: the legend is its label. */
.launch {
  display: grid;
  gap: var(--space-3);
  min-width: 0;
  margin: 0;
  padding: 0;
  border: 0;
}

.launch legend {
  padding: 0 0 var(--space-3);
  color: var(--text-secondary);
  font-size: var(--text-xs);
  font-weight: var(--weight-medium);
}

.check {
  display: flex;
  align-items: center;
  gap: var(--space-3);
  font-size: var(--text-sm);
  cursor: pointer;
}

.check input {
  flex-shrink: 0;
  width: 16px;
  height: 16px;
  margin: 0;
  accent-color: var(--accent);
}

@media (pointer: coarse) {
  .check {
    min-height: 44px;
  }

  .launch,
  .check {
    row-gap: 0;
  }
}
</style>
