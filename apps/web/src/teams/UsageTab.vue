<script setup lang="ts">
/**
 * The owner's Usage tab (docs/teams.md § Web): one `GET /api/team/usage` read
 * for the header's range, folded two ways — by member with the team's total,
 * and by shared account with its sharer and a Who used action.
 */
import { computed, ref, watch } from "vue"
import AppButton from "@/components/ui/AppButton.vue"
import AppCard from "@/components/ui/AppCard.vue"
import Badge from "@/components/ui/Badge.vue"
import Banner from "@/components/ui/Banner.vue"
import DataTable, { type Column } from "@/components/ui/DataTable.vue"
import EmptyState from "@/components/ui/EmptyState.vue"
import { teamCopy as copy } from "../i18n/copy"
import UsageGlyph from "./UsageGlyph.vue"
import { rangeSince, usageByAccount, usageByMember, type MemberUsage, type UsageRange, type UsageTotal } from "./shares"
import { count, money, type ScopeNames } from "./summary"
import { fetchUsage, type TeamMember, type TeamShare, type TeamUsage } from "./client"

const props = defineProps<{
  capture: () => () => boolean
  range: UsageRange
  shares: TeamShare[]
  members: TeamMember[]
  myId: string | null
  names: ScopeNames
}>()

const emit = defineEmits<{ whoUsed: [TeamShare] }>()

const usage = ref<TeamUsage | null>(null)
const loading = ref(false)
const error = ref("")

/** Only the read for the range on screen may land; an older one is dropped. */
let latest = 0
async function load() {
  const fresh = props.capture()
  const mine = ++latest
  loading.value = true
  error.value = ""
  try {
    const result = await fetchUsage(rangeSince(props.range))
    if (fresh() && mine === latest) usage.value = result
  } catch (e) {
    if (fresh() && mine === latest) error.value = e instanceof Error ? e.message : copy.usageFailed
  } finally {
    if (fresh() && mine === latest) loading.value = false
  }
}
watch(() => props.range, () => { void load() }, { immediate: true })
defineExpose({ load })

type MemberRow = MemberUsage & { total?: boolean }
const memberRows = computed<MemberRow[]>(() => {
  if (!usage.value) return []
  const { rows, total } = usageByMember(usage.value, props.members)
  return rows.length ? [...rows, { userId: "", label: copy.teamTotal, ...total, total: true }] : []
})
const accountRows = computed(() => (usage.value ? usageByAccount(usage.value, props.shares) : []))

const memberColumns: Column<MemberRow>[] = [
  { key: "member", header: copy.columnMember },
  { key: "requests", header: copy.columnRequests, numeric: true, width: "112px" },
  { key: "spend", header: copy.columnSpend, numeric: true, width: "112px" },
]
const accountColumns: Column<UsageTotal & { share: TeamShare }>[] = [
  { key: "account", header: copy.columnAccount },
  { key: "sharedBy", header: copy.columnSharedBy },
  { key: "requests", header: copy.columnRequests, numeric: true, width: "104px" },
  { key: "spend", header: copy.columnSpend, numeric: true, width: "104px" },
  { key: "actions", header: "", srHeader: copy.columnActions, align: "end", width: "64px" },
]
</script>

<template>
  <div class="usage-tab">
    <Banner v-if="error" tone="error" class="usage-alert">
      {{ error }}
      <template #actions>
        <AppButton size="sm" variant="ghost" :loading="loading" @click="load">{{ copy.retry }}</AppButton>
      </template>
    </Banner>

    <div class="tables" :aria-busy="loading ? 'true' : undefined">
      <AppCard class="by-member" :title="copy.byMember" fill flush>
        <DataTable v-if="memberRows.length" :columns="memberColumns" :rows="memberRows" :row-key="row => row.userId || 'total'" :caption="copy.byMemberCaption">
          <template #cell-member="{ row }">
            <span class="who" :class="{ total: row.total }">
              <span>{{ row.label }}</span>
              <Badge v-if="!row.total && row.userId === myId">{{ copy.you }}</Badge>
            </span>
          </template>
          <template #cell-requests="{ row }"><span :class="{ total: row.total }">{{ count(row.requests) }}</span></template>
          <template #cell-spend="{ row }"><span :class="{ total: row.total }">{{ money(row.spend) }}</span></template>
        </DataTable>
        <p v-else-if="loading && !usage" class="note" role="status">{{ copy.loading }}</p>
        <EmptyState v-else-if="usage" compact :title="copy.usageEmpty" />
      </AppCard>

      <AppCard class="by-account" :title="copy.byAccount" fill flush>
        <DataTable v-if="accountRows.length" :columns="accountColumns" :rows="accountRows" :row-key="row => row.share.accountId" :caption="copy.byAccountCaption">
          <template #cell-account="{ row }">
            <span class="who">
              <span class="account">{{ row.share.label }}</span>
              <Badge>{{ row.share.kind === "account" ? names.provider(row.share.provider) : row.share.kind === "cli" ? copy.cli : copy.custom }}</Badge>
            </span>
          </template>
          <template #cell-sharedBy="{ row }">{{ row.share.sharedBy.label }}</template>
          <template #cell-requests="{ row }">{{ count(row.requests) }}</template>
          <template #cell-spend="{ row }">{{ money(row.spend) }}</template>
          <template #cell-actions="{ row }">
            <AppButton size="sm" variant="ghost" icon-only :label="copy.whoUsedOn(row.share.label)" @click="emit('whoUsed', row.share)">
              <template #icon><UsageGlyph /></template>
            </AppButton>
          </template>
        </DataTable>
        <p v-else-if="loading && !usage" class="note" role="status">{{ copy.loading }}</p>
        <EmptyState v-else compact :title="copy.sharedEmptyTitle" />
      </AppCard>
    </div>
  </div>
</template>

<style scoped>
.usage-tab {
  display: flex;
  flex-direction: column;
  flex: 1;
  min-height: 0;
}

.usage-alert {
  flex-shrink: 0;
  margin-bottom: var(--space-4);
}

/* Two datasets side by side, each its own scroll region; stacked on a phone. */
.tables {
  display: grid;
  grid-template-columns: minmax(0, 2fr) minmax(0, 3fr);
  gap: var(--space-4);
  flex: 1;
  min-height: 0;
}

.who {
  display: inline-flex;
  align-items: center;
  gap: var(--space-2);
  min-width: 0;
}

.account {
  color: var(--text);
  font-weight: var(--weight-medium);
}

.total {
  color: var(--text);
  font-weight: var(--weight-semibold);
}

.note {
  margin: 0;
  padding: var(--space-5);
  font-size: var(--text-sm);
  color: var(--muted);
}

/* On a phone a row is a card and its action is the last line, unlabelled. */
@media (max-width: 768px) {
  :deep(td.end::before) {
    display: none;
  }
}

@media (max-width: 1080px) {
  .tables {
    grid-template-columns: minmax(0, 1fr);
    grid-template-rows: auto auto;
  }

  .tables :deep(.card.fill) {
    height: auto;
  }
}
</style>
