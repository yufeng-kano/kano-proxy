<script setup lang="ts">
/**
 * Access: the user's credentials, split into tabs rather than stacked so no
 * dataset pushes another off-screen (docs/admin-ui.md § Access page,
 * § Anti-scroll rules).
 *
 * - **Keys** — the list. Create, edit, and revoke all run in one dialog
 *   (CreateKeyDialog); a fresh key's plaintext is shown once inside that
 *   dialog's done step and nowhere else, while the list refreshes behind it.
 *   A key a CLI device minted names its device under the key's name.
 * - **Connectors** — which launch keys called which claude.ai connectors
 *   (docs/mcp-connectors.md § What is recorded); read-only.
 * - **Devices** — the CLI devices (docs/cli.md): a device is a rotating token
 *   family that can mint keys, so it is revoked here, beside them.
 * - **Connect** — the base URLs this deployment actually serves, derived from
 *   the current host, never hardcoded.
 */
import { computed, onMounted, ref, watch } from "vue"
import CliDevicesSection from "@/components/access/CliDevicesSection.vue"
import CreateKeyDialog from "@/components/CreateKeyDialog.vue"
import ActionIcon from "@/components/ui/ActionIcon.vue"
import AppButton from "@/components/ui/AppButton.vue"
import AppCard from "@/components/ui/AppCard.vue"
import Banner from "@/components/ui/Banner.vue"
import CopyField from "@/components/ui/CopyField.vue"
import DataTable from "@/components/ui/DataTable.vue"
import type { Column } from "@/components/ui/DataTable.vue"
import EmptyState from "@/components/ui/EmptyState.vue"
import PageHeader from "@/components/ui/PageHeader.vue"
import SectionNav from "@/components/ui/SectionNav.vue"
import type { SectionItem } from "@/components/ui/SectionNav.vue"
import { useAuth } from "@/composables/useAuth"
import { useCli } from "@/composables/useCli"
import { useI18n } from "@/i18n"
import { clientBaseUrls, listConnectorUse, listKeys } from "@/services/api"
import type { ApiKey, ConnectorUse } from "@/types"

type Tab = "keys" | "devices" | "connectors" | "connect"

/**
 * Wire identifiers, not copy: the header name a client sends and the shape of
 * a model id on both bases (docs/api.md). They are protocol, so they read the
 * same in every locale — same call as the `slug/*` preview in the custom
 * endpoint dialog.
 */
const API_KEY_HEADER = "x-api-key"
const MODEL_ID_FORM = "provider/model"

const { t, format } = useI18n()
const { user } = useAuth()
const cli = useCli()

const tab = ref<Tab>("keys")
const keys = ref<ApiKey[]>([])
const loading = ref(true)
const error = ref<string | null>(null)
const connectorUse = ref<ConnectorUse[]>([])
const connectorsLoading = ref(true)

const showDialog = ref(false)
const editingKey = ref<ApiKey | null>(null)

const baseUrls = clientBaseUrls()

const tabs = computed<SectionItem[]>(() => [
  { id: "keys", label: t("access.tab.keys"), count: keys.value.length },
  { id: "devices", label: t("access.tab.devices"), count: cli.state.devices?.length ?? null },
  { id: "connectors", label: t("access.tab.connectors"), count: connectorUse.value.length },
  { id: "connect", label: t("access.tab.connect") },
])

/**
 * Four data columns plus the edit control at the far right. The pencil gets a
 * declared width and its own (unlabelled) track rather than riding beside the
 * name: inline it lands at a different x-position on every row, and a column of
 * controls that zigzags is one the eye has to search for. Revoke is not a
 * column at all — it lives in the edit dialog (docs/admin-ui.md § Access page).
 */
const columns = computed<Column<ApiKey>[]>(() => [
  { key: "name", header: t("keys.column.name") },
  { key: "prefix", header: t("keys.column.key") },
  { key: "limit", header: t("keys.column.limit"), numeric: true },
  { key: "lastUsed", header: t("keys.column.lastUsed") },
  { key: "edit", header: "", srHeader: t("action.edit"), align: "end", width: "56px" },
])

/** Read-only: revoking happens on the Keys and Devices tabs (docs/admin-ui.md § Access page). */
const connectorColumns = computed<Column<ConnectorUse>[]>(() => [
  { key: "connector", header: t("connectors.column.connector") },
  { key: "key", header: t("connectors.column.key") },
  { key: "calls", header: t("connectors.column.calls"), numeric: true },
  { key: "lastUsed", header: t("connectors.column.lastUsed") },
  { key: "firstUsed", header: t("connectors.column.firstUsed"), hideOnMobile: true },
])

onMounted(() => {
  // Every CLI cache read and write is scoped to the user id, so this lands
  // before the first load, exactly as the Providers page does.
  cli.setUserId(user.value?.id ?? null)
  void load()
  void loadConnectorUse()
  void cli.load()
})

watch(
  () => user.value?.id ?? null,
  (id) => cli.setUserId(id),
)

function onSelectTab(id: string) {
  tab.value = id === "connect" || id === "devices" || id === "connectors" ? id : "keys"
}

async function loadConnectorUse() {
  try {
    connectorUse.value = await listConnectorUse()
  } catch {
    error.value = t("connectors.error.load")
  } finally {
    connectorsLoading.value = false
  }
}

async function load() {
  error.value = null
  try {
    keys.value = await listKeys()
  } catch {
    error.value = t("keys.error.load")
  } finally {
    loading.value = false
  }
}

/** Both lists, whichever tab is open: the tab counts come from both. */
const refreshing = ref(false)

async function onRefresh() {
  refreshing.value = true
  try {
    await Promise.all([load(), loadConnectorUse(), cli.load({ refresh: true })])
  } finally {
    refreshing.value = false
  }
}

function openCreate() {
  editingKey.value = null
  showDialog.value = true
}

function openEdit(key: ApiKey) {
  editingKey.value = key
  showDialog.value = true
}

function closeDialog() {
  showDialog.value = false
  editingKey.value = null
}

/**
 * The key's spend against its ceiling: "$3.20 / $50.00", spend alone when
 * unlimited, an em dash when the window sum was unreadable.
 */
function spendCell(key: ApiKey): string {
  const spend = format.currency(key.window_spend ?? null)
  if (key.spend_limit == null) return spend
  return `${spend} / ${format.currency(key.spend_limit)}`
}
</script>

<template>
  <div class="page">
    <PageHeader :title="t('access.title')" :refreshing="refreshing" @refresh="onRefresh">
      <template #actions>
        <AppButton v-if="tab === 'keys'" variant="primary" @click="openCreate">
          <template #icon><ActionIcon name="plus" /></template>
          {{ t("keys.create") }}
        </AppButton>
      </template>
      <template #nav>
        <SectionNav
          :items="tabs"
          :active="tab"
          :label="t('access.title')"
          @select="onSelectTab"
        />
      </template>
    </PageHeader>

    <Banner v-if="error" tone="error" class="page-alert">
      {{ error }}
      <template #actions>
        <AppButton size="sm" variant="ghost" @click="error = null">
          {{ t("action.dismiss") }}
        </AppButton>
      </template>
    </Banner>

    <!-- --- Keys ---------------------------------------------------------- -->
    <section
      v-if="tab === 'keys'"
      id="panel-keys"
      class="panel"
      role="tabpanel"
      :aria-label="t('access.tab.keys')"
    >
      <AppCard fill flush class="list">
        <div v-if="loading" class="skeletons">
          <span class="sr-only" role="status">{{ t("app.loading") }}</span>
          <div v-for="i in 3" :key="i" class="skeleton-row" aria-hidden="true">
            <span class="skeleton skeleton-name" />
            <span class="skeleton skeleton-meta" />
          </div>
        </div>

        <!-- No action slot: Create key is in the sticky header, present at every
             scroll depth and in every state of the page (docs/admin-ui.md
             § Component primitives). -->
        <EmptyState
          v-else-if="!keys.length"
          :title="t('keys.empty.title')"
          :body="t('keys.empty.body')"
        />

        <DataTable
          v-else
          :columns="columns"
          :rows="keys"
          :row-key="(k) => k.id"
          :caption="t('access.tab.keys')"
        >
          <template #cell-name="{ row }">
            <div class="name-cell">
              <span class="name">{{ row.name }}</span>
              <!-- The minting device, where the key is revoked — the only place
                   the link is needed (docs/admin-ui.md § Access page). -->
              <span v-if="row.device_name" class="from-device">
                {{ t("keys.fromDevice", { device: row.device_name }) }}
              </span>
            </div>
          </template>
          <template #cell-edit="{ row }">
            <AppButton
              size="sm"
              variant="ghost"
              icon-only
              :label="t('keys.editKey', { name: row.name })"
              @click="openEdit(row)"
            >
              <template #icon><ActionIcon name="edit" /></template>
            </AppButton>
          </template>
          <template #cell-prefix="{ row }">
            <code class="mono">{{ row.key_prefix }}</code>
          </template>
          <template #cell-limit="{ row }">
            <span class="tabular">{{ spendCell(row) }}</span>
          </template>
          <template #cell-lastUsed="{ row }">
            <span v-if="row.last_used_at" :title="format.dateTime(row.last_used_at)">
              {{ format.relative(row.last_used_at) }}
            </span>
            <span v-else class="never">{{ t("state.never") }}</span>
          </template>
        </DataTable>
      </AppCard>
    </section>

    <!-- --- Devices ------------------------------------------------------- -->
    <section
      v-else-if="tab === 'devices'"
      id="panel-devices"
      class="panel"
      role="tabpanel"
      :aria-label="t('access.tab.devices')"
    >
      <!-- Revoking a device takes its keys along, so the key list reloads. -->
      <CliDevicesSection @changed="load" />
    </section>

    <!-- --- Connectors ---------------------------------------------------- -->
    <section
      v-else-if="tab === 'connectors'"
      id="panel-connectors"
      class="panel"
      role="tabpanel"
      :aria-label="t('access.tab.connectors')"
    >
      <AppCard fill flush class="list">
        <div v-if="connectorsLoading" class="skeletons">
          <span class="sr-only" role="status">{{ t("app.loading") }}</span>
          <div v-for="i in 3" :key="i" class="skeleton-row" aria-hidden="true">
            <span class="skeleton skeleton-name" />
            <span class="skeleton skeleton-meta" />
          </div>
        </div>

        <EmptyState
          v-else-if="!connectorUse.length"
          :title="t('connectors.empty.title')"
          :body="t('connectors.empty.body')"
        />

        <DataTable
          v-else
          :columns="connectorColumns"
          :rows="connectorUse"
          :row-key="(r) => `${r.server_id}:${r.first_used_at}:${r.api_key_name}`"
          :caption="t('access.tab.connectors')"
        >
          <template #cell-connector="{ row }">
            <div class="name-cell">
              <span v-if="row.server_name" class="name">{{ row.server_name }}</span>
              <code v-else class="mono name">{{ row.server_id }}</code>
              <span v-if="row.account_label" class="from-device">
                {{ t("connectors.via", { account: row.account_label }) }}
              </span>
            </div>
          </template>
          <template #cell-key="{ row }">
            <div class="name-cell">
              <span class="name">{{ row.api_key_name }}</span>
              <span class="from-device">
                <span v-if="row.device_name">{{ t("keys.fromDevice", { device: row.device_name }) }}</span>
                <span v-if="row.device_name && row.key_live" aria-hidden="true"> · </span>
                <span
                  v-if="row.key_live"
                  class="still-active"
                  :title="t('connectors.stillActiveHint')"
                >{{ t("connectors.stillActive") }}</span>
              </span>
            </div>
          </template>
          <template #cell-calls="{ row }">
            <span class="calls">
              <span class="tabular">{{ format.integer(row.calls) }}</span>
              <span v-if="row.failures > 0" class="failed">{{ t("connectors.failed", { count: row.failures }) }}</span>
            </span>
          </template>
          <template #cell-lastUsed="{ row }">
            <span :title="format.dateTime(row.last_used_at)">{{ format.relative(row.last_used_at) }}</span>
          </template>
          <template #cell-firstUsed="{ row }">
            <span :title="format.dateTime(row.first_used_at)">{{ format.relative(row.first_used_at) }}</span>
          </template>
        </DataTable>
      </AppCard>
    </section>

    <!-- --- Connect ------------------------------------------------------- -->
    <section
      v-else
      id="panel-connect"
      class="panel"
      role="tabpanel"
      :aria-label="t('access.tab.connect')"
    >
      <!-- `fill` like the key list: Connect is short and would otherwise hug
           its content, resizing the card on every tab switch. A tab changes
           what is on the surface, not how big the surface is. -->
      <AppCard fill class="list" :title="t('keys.connect.title')">
        <div class="connect">
          <CopyField
            :label="t('keys.connect.openai')"
            :value="baseUrls.openai"
            @error="error = $event"
          />
          <CopyField
            :label="t('keys.connect.anthropic')"
            :value="baseUrls.anthropic"
            @error="error = $event"
          />

          <dl class="details">
            <div class="detail">
              <dt>{{ t("keys.connect.protocols") }}</dt>
              <dd>{{ t("keys.connect.protocolsValue") }}</dd>
            </div>
            <div class="detail">
              <dt>{{ t("keys.connect.auth") }}</dt>
              <dd>{{ t("keys.connect.authValue", { header: API_KEY_HEADER }) }}</dd>
            </div>
          </dl>

          <p class="hint">{{ t("keys.connect.modelHint", { example: MODEL_ID_FORM }) }}</p>
        </div>
      </AppCard>
    </section>

    <CreateKeyDialog
      v-if="showDialog"
      :editing="editingKey"
      @close="closeDialog"
      @saved="load"
    />
  </div>
</template>

<style scoped>
/*
 * The page fills the content region exactly, which is what gives
 * `AppCard fill` a bounded box to scroll the lists inside of instead of
 * growing the page (docs/admin-ui.md § Anti-scroll rules).
 *
 * Every value here is AppShell's own, inherited rather than restated: it owns
 * the padding and knows how much chrome sits above this region, and a second
 * copy would drift the first time only one of them changed breakpoint.
 */
.page {
  display: flex;
  flex-direction: column;
  height: calc(
    100dvh - var(--page-chrome, 0px) - var(--page-top, var(--space-6)) -
      var(--page-bottom, var(--space-12))
  );
}

.page-alert {
  flex-shrink: 0;
  margin-bottom: var(--space-4);
}

.panel {
  display: flex;
  flex-direction: column;
  gap: var(--space-4);
  flex: 1;
  min-height: 0;
}

/* --- Cards -------------------------------------------------------------- */

/* Every tab's card fills the panel, so switching tabs does not resize the
   page. `AppCard fill` scrolls its own body, so no panel scrolls itself. */
.list {
  flex: 1;
  min-height: 0;
}

.name-cell {
  display: flex;
  flex-direction: column;
  gap: 2px;
  min-width: 0;
}

.name {
  display: block;
  overflow: hidden;
  text-overflow: ellipsis;
  white-space: nowrap;
}

.from-device {
  color: var(--muted);
  font-size: var(--text-xs);
}

.never {
  color: var(--faint);
}

.from-device .still-active {
  color: var(--warn);
}

.calls {
  white-space: nowrap;
}

.failed {
  margin-left: var(--space-1);
  color: var(--warn);
  font-size: var(--text-xs);
}

/* --- Connect ------------------------------------------------------------ */

.connect {
  display: grid;
  gap: var(--space-3);
}

.details {
  display: grid;
  gap: var(--space-2);
  margin: 0;
  padding-top: var(--space-1);
}

.detail {
  display: grid;
  grid-template-columns: 128px minmax(0, 1fr);
  align-items: baseline;
  gap: var(--space-3);
}

.detail dt {
  color: var(--muted);
  font-size: var(--text-xs);
}

.detail dd {
  margin: 0;
  min-width: 0;
  color: var(--text-secondary);
  font-size: var(--text-sm);
  overflow-wrap: anywhere;
}

.hint {
  margin: 0;
  color: var(--muted);
  font-size: var(--text-xs);
  overflow-wrap: anywhere;
}

/* --- First paint -------------------------------------------------------- */

.skeletons {
  display: grid;
  gap: var(--space-4);
  padding: var(--space-5) var(--space-4);
}

.skeleton-row {
  display: grid;
  grid-template-columns: minmax(0, 1fr) minmax(0, 1.4fr);
  gap: var(--space-4);
}

.skeleton {
  display: block;
  height: var(--text-sm);
  border-radius: var(--radius-full);
  background: var(--hover);
}

.skeleton-name {
  width: 60%;
}

.skeleton-meta {
  width: 85%;
}

@media (max-width: 640px) {
  .detail {
    grid-template-columns: minmax(0, 1fr);
    gap: var(--space-1);
  }
}
</style>
