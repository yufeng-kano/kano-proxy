<script setup lang="ts">
/**
 * The group dialog's picker: every provider's models in one searchable list. A
 * press adds a target to the model it was opened for, or takes it back out.
 */
import { computed, ref, watch } from "vue"
import GroupPaneHead from "@/components/groups/GroupPaneHead.vue"
import ActionIcon from "@/components/ui/ActionIcon.vue"
import TextInput from "@/components/ui/TextInput.vue"
import type { TargetAccounts } from "@/composables/useTargetAccounts"
import { useI18n } from "@/i18n"
import { asBuiltin, identityOf, isTargetId, toTargetRow, type ModelRow } from "@/services/groupTargets"
import { MODEL_GROUP_TARGETS_MAX, type CatalogModel, type ModelGroupTarget } from "@/types"

const props = defineProps<{
  /** The dialog's working copy, edited in place. */
  model: ModelRow
  title: string
  catalog: CatalogModel[]
  accounts: TargetAccounts
}>()
const emit = defineEmits<{ back: []; error: [string | null] }>()

/** The dialog keeps both filters, so the next model's picker opens on them: "" is every provider, and "" is any of its accounts. */
const providerFilter = defineModel<string>("provider", { required: true })
const accountFilter = defineModel<string>("account", { required: true })
const query = ref("")

const { t } = useI18n()

/**
 * How many models the picker draws per provider: a ceiling on what a large
 * provider costs to render. The search is how anything past it is reached.
 */
const MAX_MODELS = 50

/** The picker's account choice: only a builtin has a pool to choose from. */
const pickerAccounts = computed(() =>
  asBuiltin(providerFilter.value) ? props.accounts.accountsFor(providerFilter.value) : [],
)

const accountsNote = computed(() => props.accounts.loadNote(providerFilter.value))

const trimmedQuery = computed(() => query.value.trim())

/** The providers with anything in the catalog: the picker's provider choice. */
const catalogProviders = computed(() => {
  const listed = new Set(props.catalog.map((m) => m.provider))
  return props.accounts.providers.value.filter((p) => listed.has(p.id))
})

/**
 * The picker's list, one section per provider.
 *
 * `display_name` is a **search key only** — the list renders the id alone
 * (docs/admin-ui.md § Groups page), but "Opus 4.8" still has to find
 * `claude-opus-4-8`, so the friendly name stays in the match.
 */
const sections = computed(() => {
  const q = trimmedQuery.value.toLowerCase()
  return catalogProviders.value
    .filter((p) => !providerFilter.value || p.id === providerFilter.value)
    .map((p) => ({
      ...p,
      models: props.catalog
        .filter(
          (m) =>
            m.provider === p.id &&
            isTargetId(m.id) &&
            (m.id.toLowerCase().includes(q) || m.display_name.toLowerCase().includes(q)),
        )
        .slice(0, MAX_MODELS),
    }))
    .filter((p) => p.models.length > 0)
})

watch(providerFilter, (key) => {
  accountFilter.value = ""
  props.accounts.ensureAccounts(key)
})

/** The target a pick would add: on the chosen account, else on the provider's default. */
function pickOf(pick: CatalogModel): ModelGroupTarget {
  const options = props.accounts.accountsFor(pick.provider)
  const account = asBuiltin(pick.provider)
    ? options.find((a) => a.id === accountFilter.value)
    : options[0]
  return {
    model: pick.id,
    account_id: account?.pin ? account.id : null,
    account_label: account?.pin ? account.label : null,
  }
}

function indexOfPick(pick: CatalogModel): number {
  const identity = identityOf(pickOf(pick))
  return props.model.targets.findIndex((target) => identityOf(target) === identity)
}

/** Adds the pick at the end, or takes it back out, so a mis-tap costs one more tap. */
function togglePick(pick: CatalogModel) {
  emit("error", null)
  const index = indexOfPick(pick)
  const upstreamName = pick.id.slice(pick.id.indexOf("/") + 1)
  if (index !== -1) {
    props.model.targets.splice(index, 1)
    if (props.model.name === props.model.autoName && props.model.name === upstreamName) props.model.name = ""
    return
  }
  if (props.model.targets.length >= MODEL_GROUP_TARGETS_MAX) {
    emit("error", t("groups.error.targetsMax", { max: MODEL_GROUP_TARGETS_MAX }))
    return
  }
  props.model.targets.push(toTargetRow(pickOf(pick)))
  // Most names are the upstream's own, so an unnamed model takes the first pick's.
  if (!props.model.name.trim()) props.model.name = props.model.autoName = upstreamName
}
</script>

<template>
  <GroupPaneHead always :title="title" @back="emit('back')">
    <div class="filters">
      <TextInput
        v-model="query"
        type="search"
        class="filter-search"
        :placeholder="t('groups.dialog.searchPlaceholder')"
        :aria-label="t('groups.dialog.searchPlaceholder')"
      />
      <select v-model="providerFilter" class="select" :aria-label="t('groups.dialog.providerLabel')">
        <option value="">{{ t("groups.dialog.allProviders") }}</option>
        <option v-for="p in catalogProviders" :key="p.id" :value="p.id">{{ p.label }}</option>
      </select>
      <span v-if="accountsNote" class="filter-note" role="status">{{ accountsNote }}</span>
      <select
        v-if="pickerAccounts.length"
        v-model="accountFilter"
        class="select"
        :aria-label="t('groups.dialog.accountFilterLabel')"
      >
        <option value="">{{ t("groups.account.any") }}</option>
        <option v-for="a in pickerAccounts" :key="a.id" :value="a.id">{{ a.label }}</option>
      </select>
    </div>
  </GroupPaneHead>

  <section v-for="group in sections" :key="group.id" :aria-label="group.label">
    <h4 v-if="!providerFilter" class="group-title">{{ group.label }}</h4>
    <ul class="rows">
      <li v-for="pick in group.models" :key="pick.id">
        <button
          type="button"
          class="pick"
          :aria-pressed="indexOfPick(pick) !== -1"
          @click="togglePick(pick)"
        >
          <code class="mono pick-id">{{ pick.id }}</code>
          <ActionIcon :name="indexOfPick(pick) !== -1 ? 'check' : 'plus'" />
        </button>
      </li>
    </ul>
  </section>
  <p v-if="!sections.length" class="empty">
    {{
      trimmedQuery
        ? t("groups.dialog.noMatches", { query: trimmedQuery })
        : t("groups.dialog.catalogEmpty")
    }}
  </p>
</template>

<style scoped>
.filters {
  display: flex;
  flex-wrap: wrap;
  gap: var(--space-2);
  padding: 0 var(--space-5) var(--space-3);
}

.filter-search {
  flex: 1 1 100%;
}

.filter-note {
  align-self: center;
  flex: 1 1 0;
  color: var(--muted);
  font-size: var(--text-xs);
}

.filters .select {
  flex: 1 1 0;
  width: auto;
  min-width: 0;
}

.group-title {
  margin: 0;
  padding: var(--space-4) var(--space-5) var(--space-1);
  color: var(--text-secondary);
  font-size: var(--text-xs);
  font-weight: var(--weight-medium);
}

.rows {
  width: 100%;
  margin: 0;
  padding: 0;
  list-style: none;
}

.pick {
  display: flex;
  align-items: center;
  justify-content: space-between;
  gap: var(--space-3);
  width: 100%;
  min-height: 34px;
  padding: var(--space-1) var(--space-5);
  border: none;
  background: transparent;
  color: var(--text);
  text-align: left;
  cursor: pointer;
}

.pick:hover {
  background: var(--hover);
}

.pick:focus-visible {
  outline-offset: -3px;
}

.pick-id {
  min-width: 0;
  font-size: var(--text-xs);
  overflow-wrap: anywhere;
}

.pick svg {
  flex-shrink: 0;
  width: 16px;
  height: 16px;
  color: var(--faint);
}

.pick[aria-pressed="true"] {
  font-weight: var(--weight-semibold);
}

.pick[aria-pressed="true"] svg {
  color: var(--ok);
}

.empty {
  margin: 0;
  padding: var(--space-5);
  color: var(--muted);
  font-size: var(--text-sm);
  overflow-wrap: anywhere;
}

@media (max-width: 767px) {
  .filters,
  .group-title,
  .pick {
    padding-inline: var(--space-4);
  }
}

@media (pointer: coarse) {
  .pick {
    min-height: 44px;
  }

  .pick-id {
    font-size: var(--text-sm);
  }
}
</style>
