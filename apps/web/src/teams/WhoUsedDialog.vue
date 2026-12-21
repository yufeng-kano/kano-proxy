<script setup lang="ts">
/**
 * Who used one share (docs/teams.md § Web, Dialogs): the owner on any share, a
 * sharer on their own. One row per person who may use it right now (the
 * read's `access`), zero rows included, each expanding to its models. Its own
 * range, read on open, so it answers without the Usage tab.
 */
import { computed, ref, watch } from "vue"
import AppButton from "@/components/ui/AppButton.vue"
import ActionIcon from "@/components/ui/ActionIcon.vue"
import Badge from "@/components/ui/Badge.vue"
import Banner from "@/components/ui/Banner.vue"
import DataTable, { type Column } from "@/components/ui/DataTable.vue"
import Modal from "@/components/ui/Modal.vue"
import Segmented from "@/components/ui/Segmented.vue"
import { teamCopy as copy } from "../i18n/copy"
import CapMeter from "./CapMeter.vue"
import { USAGE_RANGES, capPercent, rangeSince, whoUsed, type UsageRange } from "./shares"
import { count, money, usageWords } from "./summary"
import { shortDate } from "./time"
import { fetchUsage, type TeamMember, type TeamShare, type TeamUsage } from "./client"

const props = defineProps<{
  capture: () => () => boolean
  share: TeamShare
  members: TeamMember[]
  myId: string | null
  range: UsageRange
}>()

const emit = defineEmits<{ close: [] }>()

const range = ref<UsageRange>(props.range)
const rangeModel = computed<string | number>({ get: () => range.value, set: value => { range.value = value as UsageRange } })
const rangeOptions = USAGE_RANGES.map(value => ({ value, label: copy.range[value]! }))

const usage = ref<TeamUsage | null>(null)
const loading = ref(false)
const error = ref("")
let latest = 0
async function load() {
  const fresh = props.capture()
  const mine = ++latest
  loading.value = true
  error.value = ""
  try {
    const result = await fetchUsage(rangeSince(range.value))
    if (fresh() && mine === latest) usage.value = result
  } catch (e) {
    if (fresh() && mine === latest) error.value = e instanceof Error ? e.message : copy.usageFailed
  } finally {
    if (fresh() && mine === latest) loading.value = false
  }
}
watch(range, () => { void load() }, { immediate: true })

const summary = computed(() => (usage.value ? whoUsed(usage.value, props.share.accountId, props.members) : null))
const open = ref(new Set<string>())
function toggle(userId: string) {
  const next = new Set(open.value)
  if (next.has(userId)) next.delete(userId)
  else next.add(userId)
  open.value = next
}

type Row =
  | { key: string; type: "person"; userId: string; label: string; requests: number; spend: number; share: number; models: number }
  | { key: string; type: "model"; model: string; requests: number; spend: number }

const rows = computed<Row[]>(() => {
  const out: Row[] = []
  for (const person of summary.value?.rows ?? []) {
    out.push({ key: `p:${person.userId}`, type: "person", userId: person.userId, label: person.label, requests: person.requests, spend: person.spend, share: person.share, models: person.models.length })
    if (open.value.has(person.userId)) {
      for (const model of person.models) out.push({ key: `m:${person.userId}:${model.model}`, type: "model", ...model })
    }
  }
  return out
})

const columns: Column<Row>[] = [
  { key: "member", header: copy.columnMember },
  { key: "requests", header: copy.columnRequests, numeric: true, width: "96px" },
  { key: "spend", header: copy.columnSpend, numeric: true, width: "104px" },
  { key: "part", header: copy.columnShareOfSpend, width: "152px" },
]

/** Who a cap binds: everyone but its sharer, named from the reader's side. */
const capWho = computed(() => (props.share.mine ? copy.everyoneButYou : copy.everyoneBut(props.share.sharedBy.label)))
</script>

<template>
  <Modal :title="copy.whoUsedTitle(share.label)" size="md" @close="emit('close')">
    <div class="body">
      <div class="top">
        <Segmented v-model="rangeModel" :options="rangeOptions" :label="copy.rangeLabel" size="sm" />
        <p v-if="summary" class="totals">
          <strong>{{ count(summary.total.requests) }}</strong> {{ copy.requestsWord(summary.total.requests === 1) }} ·
          <strong>{{ money(summary.total.spend) }}</strong> {{ copy.estimatedWord }}
        </p>
      </div>

      <div v-for="cap in share.caps" :key="cap.id" class="cap">
        <span class="cap-label">{{ copy.teamCap }}</span>
        <CapMeter class="cap-meter" :percent="capPercent(cap)" :label="copy.capOn(share.label)" />
        <span class="cap-amount">{{ usageWords(cap) }}</span>
        <span class="cap-note">
          {{ copy.capWindow[cap.interval] }}, {{ capWho }}<template v-if="cap.nextResetAt"> · {{ copy.resetsShort(shortDate(cap.nextResetAt)) }}</template>
        </span>
      </div>

      <Banner v-if="error" tone="error">
        {{ error }}
        <template #actions>
          <AppButton size="sm" variant="ghost" :loading="loading" @click="load">{{ copy.retry }}</AppButton>
        </template>
      </Banner>

      <p v-if="loading && !usage" class="note" role="status">{{ copy.loading }}</p>
      <p v-else-if="summary && !rows.length" class="note">{{ copy.whoUsedEmpty }}</p>

      <div v-else-if="rows.length" class="table" :aria-busy="loading ? 'true' : undefined">
        <DataTable :columns="columns" :rows="rows" :row-key="row => row.key" :caption="copy.whoUsedCaption(share.label, copy.rangeWords[range]!)">
          <template #cell-member="{ row }">
            <span v-if="row.type === 'person'" class="person">
              <button
                v-if="row.models"
                type="button"
                class="expand"
                :aria-expanded="open.has(row.userId)"
                :aria-label="copy.modelsFor(row.label)"
                :title="copy.modelsFor(row.label)"
                @click="toggle(row.userId)"
              >
                <ActionIcon name="chevron-right" />
              </button>
              <span v-else class="expand-space" />
              <span class="name">{{ row.label }}</span>
              <Badge v-if="row.userId === myId">{{ copy.you }}</Badge>
            </span>
            <code v-else class="model">{{ row.model }}</code>
          </template>
          <template #cell-requests="{ row }">{{ count(row.requests) }}</template>
          <template #cell-spend="{ row }">{{ money(row.spend) }}</template>
          <template #cell-part="{ row }">
            <span v-if="row.type === 'person'" class="part">
              <span class="bar" role="meter" :aria-valuenow="row.share" aria-valuemin="0" aria-valuemax="100" :aria-label="copy.shareOfSpendFor(row.label)">
                <span class="bar-fill" :style="{ width: `${row.share}%` }" />
              </span>
              <span class="pct">{{ row.share }}%</span>
            </span>
          </template>
        </DataTable>
      </div>
    </div>
  </Modal>
</template>

<style scoped>
.body {
  display: flex;
  flex-direction: column;
  gap: var(--space-4);
  min-height: 0;
  min-width: 0;
}

.top {
  display: flex;
  align-items: center;
  justify-content: space-between;
  flex-wrap: wrap;
  gap: var(--space-3);
}

.totals {
  margin: 0;
  font-size: var(--text-sm);
  color: var(--text-secondary);
  font-variant-numeric: tabular-nums;
}

.totals strong {
  color: var(--text);
  font-weight: var(--weight-semibold);
}

.cap {
  display: grid;
  grid-template-columns: auto minmax(0, 1fr) auto;
  align-items: center;
  column-gap: var(--space-4);
  row-gap: var(--space-1);
}

.cap-label {
  font-size: var(--text-sm);
  color: var(--text);
}

.cap-meter {
  width: 100%;
}

.cap-amount {
  font-size: var(--text-sm);
  color: var(--text-secondary);
  font-variant-numeric: tabular-nums;
}

.cap-note {
  grid-column: 2 / -1;
  font-size: var(--text-xs);
  color: var(--muted);
}

/* The table is the one part that can outgrow the sheet, so it scrolls. */
.table {
  min-height: 0;
  max-height: min(360px, 44dvh);
  overflow: auto;
  overscroll-behavior: contain;
  border: 1px solid var(--border);
  border-radius: var(--radius-sm);
}

.person {
  display: inline-flex;
  align-items: center;
  gap: var(--space-2);
  min-width: 0;
}

.name {
  color: var(--text);
}

.expand,
.expand-space {
  display: inline-flex;
  align-items: center;
  justify-content: center;
  flex-shrink: 0;
  width: 20px;
  height: 20px;
}

.expand {
  padding: 0;
  border: none;
  border-radius: var(--radius-xs);
  background: transparent;
  color: var(--muted);
  cursor: pointer;
}

.expand svg {
  width: 14px;
  height: 14px;
  transition: transform var(--duration-fast) var(--ease);
}

.expand[aria-expanded="true"] svg {
  transform: rotate(90deg);
}

.expand:hover {
  color: var(--text);
}

.model {
  padding-left: calc(20px + var(--space-2));
  font-family: var(--mono);
  font-size: var(--text-xs);
  color: var(--text-secondary);
  overflow-wrap: anywhere;
}

.part {
  display: flex;
  align-items: center;
  gap: var(--space-3);
}

.bar {
  flex: 1;
  height: 4px;
  min-width: 48px;
  border-radius: var(--radius-full);
  background: var(--bar-track);
  overflow: hidden;
}

.bar-fill {
  display: block;
  height: 100%;
  background: var(--text);
}

.pct {
  min-width: 3ch;
  font-size: var(--text-xs);
  color: var(--text-secondary);
  font-variant-numeric: tabular-nums;
  text-align: right;
}

.note {
  margin: 0;
  font-size: var(--text-sm);
  color: var(--muted);
}

@media (max-width: 768px) {
  .model {
    padding-left: 0;
  }
}
</style>
