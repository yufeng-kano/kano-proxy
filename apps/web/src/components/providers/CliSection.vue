<script setup lang="ts">
/**
 * The Providers page's CLI section (docs/admin-ui.md § CLI section): the
 * CLI providers card. Devices are not here — a device is a credential and
 * lives on the Access page beside the keys it mints. No create flow: creation
 * is `kano-proxy tunnel add`'s job, and the empty state says so. Row actions
 * sit behind the card's edit gate, same convention as the page's other
 * sections.
 *
 * The pencil opens one **Edit CLI provider** dialog holding the display name
 * and the provider's request edits. There is no expanding block under the
 * table: the list keeps its height with the gate open or closed, like the
 * custom endpoints.
 *
 * Data comes from the shared useCli singleton; the page owns loading and
 * polling, this component only renders and mutates. Its handle is scoped to
 * the signed-in user like the page's, so what it writes back lands in that
 * user's cache.
 *
 * The providers teammates share with the viewer (the team pool extension)
 * follow their own rows in the same table, read-only: no row actions, no
 * device, and the pool extension's bars under the provider cell. The viewer's
 * own rows carry the `providerRowAccessory` main.ts passes under their tags.
 */
import { computed, ref } from "vue"
import ActionIcon from "@/components/ui/ActionIcon.vue"
import AppButton from "@/components/ui/AppButton.vue"
import AppCard from "@/components/ui/AppCard.vue"
import Badge from "@/components/ui/Badge.vue"
import Banner from "@/components/ui/Banner.vue"
import DataTable from "@/components/ui/DataTable.vue"
import type { Column } from "@/components/ui/DataTable.vue"
import EmptyState from "@/components/ui/EmptyState.vue"
import EditCliProviderDialog from "@/components/providers/EditCliProviderDialog.vue"
import { useAuth } from "@/composables/useAuth"
import { useCli } from "@/composables/useCli"
import { useConfirm } from "@/composables/useConfirm"
import UsageBar from "@/components/ui/UsageBar.vue"
import { useWebExtensions } from "@/extensions"
import { useI18n } from "@/i18n"
import { deleteCliProvider } from "@/services/api"
import type { CliProvider, SharedCliProvider } from "@/types"

/** One table row: the viewer's own provider, or one lent to them (it carries `share`). */
type Row = CliProvider | SharedCliProvider

const { t, format } = useI18n()
const confirm = useConfirm()
const { user } = useAuth()
const { state, load, setUserId } = useCli()
setUserId(user.value?.id ?? null)
const { providerRowAccessory } = useWebExtensions()

const error = ref<string | null>(null)
const editing = ref(false)
const busyId = ref<string | null>(null)

/** The provider whose Edit dialog is open. */
const editingProvider = ref<CliProvider | null>(null)

const providers = computed<CliProvider[]>(() => state.providers ?? [])

const rows = computed<Row[]>(() => [...providers.value, ...(state.shared ?? [])])

function isShared(row: Row): row is SharedCliProvider {
  return "share" in row
}

const columns = computed<Column<Row>[]>(() => [
  { key: "provider", header: t("cli.providers.column.provider") },
  { key: "state", header: t("cli.providers.column.state") },
  { key: "models", header: t("cli.providers.column.models") },
  { key: "device", header: t("cli.providers.column.device"), hideOnMobile: true },
  ...(editing.value
    ? [{ key: "actions", header: "", srHeader: t("action.edit"), align: "end" as const, width: "96px" }]
    : []),
])

async function onRemove(provider: CliProvider) {
  const confirmed = await confirm({
    title: t("cli.providers.removeTitle", { name: provider.name }),
    message: t("cli.providers.removeConfirm", { slug: provider.slug }),
    confirmLabel: t("action.remove"),
  })
  if (!confirmed) return
  busyId.value = provider.id
  error.value = null
  try {
    await deleteCliProvider(provider.id)
    await load({ refresh: true })
  } catch {
    error.value = t("cli.error.remove")
  } finally {
    busyId.value = null
  }
}

/** The dialog reports a save even when only its request-edit half failed. */
async function onProviderSaved() {
  await load({ refresh: true })
}

function modelsCell(provider: Row): string {
  if (!provider.models_updated_at && provider.models.length === 0) return t("cli.providers.noModels")
  return t("cli.providers.model.count", { count: provider.models.length })
}
</script>

<template>
  <Banner v-if="error || state.error" tone="error">
    {{ error || t("cli.error.loadProviders") }}
    <template #actions>
      <AppButton size="sm" variant="ghost" @click="((error = null), (state.error = null))">
        {{ t("action.dismiss") }}
      </AppButton>
    </template>
  </Banner>

  <AppCard flush :title="t('cli.providers.title')">
    <template #actions>
      <!-- One gate for the whole section. aria-pressed: the same control
           opens and closes it, so its state must be audible as one; open it
           carries the word Done, so the exit is never a bare glyph. -->
      <AppButton
        v-if="providers.length"
        :icon-only="!editing"
        :variant="editing ? 'primary' : 'secondary'"
        :label="
          editing
            ? t('providers.section.doneEditing', { section: t('cli.providers.title') })
            : t('providers.section.edit', { section: t('cli.providers.title') })
        "
        :aria-pressed="editing"
        @click="editing = !editing"
      >
        <template #icon><ActionIcon :name="editing ? 'check' : 'edit'" /></template>
        <template v-if="editing">{{ t("action.done") }}</template>
      </AppButton>
    </template>

    <EmptyState
      v-if="!state.loading && !rows.length"
      compact
      :title="t('cli.providers.empty.title')"
    />
    <DataTable
      v-else-if="rows.length"
      :columns="columns"
      :rows="rows"
      :row-key="(p: Row) => (isShared(p) ? `shared:${p.id}` : p.id)"
      :caption="t('cli.providers.title')"
    >
      <template #cell-provider="{ row }">
        <div class="provider-cell">
          <span class="name">{{ row.name }}</span>
          <span class="meta">
            <code class="mono slug">{{ row.slug }}/*</code>
            <Badge tone="neutral">
              {{ row.format === "anthropic" ? t("custom.dialog.formatAnthropic") : t("custom.dialog.formatOpenAI") }}
            </Badge>
            <Badge v-if="row.strip_fast_mode">{{ t("providers.edits.fastModeOn") }}</Badge>
            <Badge v-if="row.strip_claude_code_line">{{ t("providers.edits.lineOn") }}</Badge>
            <Badge v-if="row.force_cache_ttl_1h">{{ t("providers.edits.cacheOn") }}</Badge>
            <Badge v-if="isShared(row) ? row.has_request_body : row.request_body">{{ t("providers.edits.bodyOn") }}</Badge>
            <!-- Capped like a shared account row's: the owner name is open-ended text, kept whole in the title. -->
            <Badge
              v-if="isShared(row)"
              class="share"
              :title="t('providers.account.shared', { owner: row.share.ownerLabel })"
            >
              <span class="share-owner">{{ t("providers.account.shared", { owner: row.share.ownerLabel }) }}</span>
            </Badge>
          </span>
          <!-- At rest, outside the gate, on the viewer's own rows only
               (docs/admin-ui.md § CLI section). -->
          <component
            :is="providerRowAccessory"
            v-if="providerRowAccessory && !isShared(row) && row.account_id"
            provider="cli"
            :account-id="row.account_id"
            :label="row.name"
          />
          <div v-if="isShared(row) && row.usage?.windows.length" class="windows">
            <UsageBar v-for="(w, i) in row.usage.windows" :key="i" :window="w" />
          </div>
        </div>
      </template>
      <template #cell-state="{ row }">
        <!-- The viewer's own provider of this slug wins every request, so the
             connection says nothing about where their traffic goes. Why is on
             hover, and read out after the word. -->
        <span v-if="isShared(row) && row.shadowed" class="conn" :title="t('custom.shared.shadowed')">
          <span class="conn-dot" aria-hidden="true" />
          {{ t("custom.shared.unavailable") }}
          <span class="sr-only">{{ t("custom.shared.shadowed") }}</span>
        </span>
        <!-- Dot + label, never color alone (docs/admin-ui.md § A11y floor). -->
        <span v-else class="conn" :class="{ on: row.connected }">
          <span class="conn-dot" aria-hidden="true" />
          {{ row.connected ? t("cli.providers.connected") : t("cli.providers.offline") }}
        </span>
      </template>
      <template #cell-models="{ row }">
        <span>{{ modelsCell(row) }}</span>
        <span
          v-if="row.models_updated_at"
          class="report-time"
          :title="format.dateTime(row.models_updated_at)"
        >
          {{ format.relative(row.models_updated_at) }}
        </span>
      </template>
      <template #cell-device="{ row }">
        <span v-if="!isShared(row) && row.device_name">{{ row.device_name }}</span>
        <span v-else class="never">—</span>
      </template>
      <template #cell-actions="{ row }">
        <!-- A lent provider is the owner's to rename or remove. -->
        <div v-if="!isShared(row)" class="row-actions">
          <AppButton
            icon-only
            variant="ghost"
            :label="t('cli.providers.editName', { name: row.name })"
            :disabled="busyId === row.id"
            @click="editingProvider = row"
          >
            <template #icon><ActionIcon name="edit" /></template>
          </AppButton>
          <AppButton
            icon-only
            variant="danger"
            :label="t('cli.providers.removeName', { name: row.name })"
            :loading="busyId === row.id"
            @click="onRemove(row)"
          >
            <template #icon><ActionIcon name="trash" /></template>
          </AppButton>
        </div>
      </template>
    </DataTable>
  </AppCard>

  <EditCliProviderDialog
    v-if="editingProvider"
    :provider="editingProvider"
    @close="editingProvider = null"
    @saved="onProviderSaved"
  />
</template>

<style scoped>
.name {
  font-weight: var(--weight-medium);
  margin-right: var(--space-2);
}

.never {
  color: var(--faint);
}

.provider-cell {
  display: flex;
  flex-direction: column;
  gap: 2px;
  min-width: 0;
}

.meta {
  display: inline-flex;
  align-items: center;
  flex-wrap: wrap;
  gap: var(--space-2);
}

.slug {
  color: var(--muted);
  font-size: var(--text-xs);
}

.conn {
  display: inline-flex;
  align-items: center;
  gap: var(--space-2);
  color: var(--muted);
  font-size: var(--text-xs);
}

.conn-dot {
  width: 7px;
  height: 7px;
  border-radius: var(--radius-full);
  background: var(--faint);
}

.conn.on {
  color: var(--ok);
}

.conn.on .conn-dot {
  background: var(--ok);
}

.report-time {
  display: block;
  color: var(--muted);
  font-size: var(--text-xs);
}

.share {
  max-width: min(100%, 16rem);
  overflow: hidden;
}

.share-owner {
  min-width: 0;
  overflow: hidden;
  text-overflow: ellipsis;
  white-space: nowrap;
}

/* The bars' columns, as on an account row: UsageBar joins them as a subgrid. */
.windows {
  display: grid;
  grid-template-columns: 78px minmax(0, 1fr) minmax(44px, auto);
  gap: var(--space-3);
  margin-top: var(--space-2);
}

@media (max-width: 640px) {
  .windows {
    grid-template-columns: 68px minmax(0, 1fr) minmax(40px, auto);
    column-gap: var(--space-2);
  }
}

.row-actions {
  display: inline-flex;
  align-items: center;
  justify-content: flex-end;
  gap: var(--space-1);
}
</style>
