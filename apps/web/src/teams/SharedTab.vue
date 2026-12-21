<script setup lang="ts">
/**
 * The Pool tab (docs/teams.md § Web "Pool tab"): one table of the caller's own
 * shares and every teammate share they may use, grouped by sharer, and under
 * it the limits teammates gave them. Every write is the page's; this only
 * says which row asked.
 */
import { computed } from "vue"
import AppButton from "@/components/ui/AppButton.vue"
import ActionIcon from "@/components/ui/ActionIcon.vue"
import AppCard from "@/components/ui/AppCard.vue"
import Badge from "@/components/ui/Badge.vue"
import DataTable, { type Column } from "@/components/ui/DataTable.vue"
import EmptyState from "@/components/ui/EmptyState.vue"
import Segmented from "@/components/ui/Segmented.vue"
import { teamCopy as copy } from "../i18n/copy"
import CapMeter from "./CapMeter.vue"
import DetailsPopover from "./DetailsPopover.vue"
import UsageGlyph from "./UsageGlyph.vue"
import ShareSwitch from "./ShareSwitch.vue"
import { accessFor, canRemove, canSeeUsage, capPercent, capWords, namesOffShare, personLabel, poolRows, statusView } from "./shares"
import { intervalWords, limitSentence, scopeWords, usageWords, type ScopeNames } from "./summary"
import { resetDate, shortDate } from "./time"
import type { ShareAccess, TeamLimit, TeamMember, TeamShare } from "./client"

const props = defineProps<{
  teamName: string
  shares: TeamShare[]
  members: TeamMember[]
  /** The rows teammates gave the caller, across their pools. */
  limits: TeamLimit[]
  isOwner: boolean
  names: ScopeNames
  busy: string
  /** Per account id, the state a switch write in flight asks for. */
  switching: Record<string, boolean>
  /** Per account id, a failed switch write's line. */
  switchFailures: Record<string, string>
  /** Per account id, the access an access write in flight asks for. */
  accessing: Record<string, ShareAccess>
  /** Per account id, a failed access write's line. */
  accessFailures: Record<string, string>
}>()

const emit = defineEmits<{ share: []; cap: [TeamShare]; whoUsed: [TeamShare]; remove: [TeamShare]; switch: [TeamShare, boolean]; access: [TeamShare, ShareAccess] }>()

const accessOptions = (["restricted", "public"] as const).map(value => ({ value, label: copy.access[value]! }))

/** What the control shows: the write in flight, else what the server holds. */
const accessOf = (share: TeamShare): ShareAccess => props.accessing[share.accountId] ?? share.access

function onAccess(share: TeamShare, value: string | number) {
  // A second change while one is in flight is ignored; the control shows the pending one.
  if (share.accountId in props.accessing || value === share.access) return
  emit("access", share, value as ShareAccess)
}

/** On the sharer's own row the switch carries active and off; any other status keeps its dot and word under it. */
const showsStatus = (share: TeamShare) => !share.mine || (share.status !== "active" && share.status !== "sharing_off")

const rows = computed(() => poolRows(props.shares, props.limits))
const sharesAnything = computed(() => rows.value.some(share => share.mine))

const columns = computed<Column<TeamShare>[]>(() => [
  { key: "account", header: copy.columnAccount },
  { key: "provider", header: copy.columnProvider },
  { key: "sharedBy", header: copy.columnSharedBy },
  { key: "shareAccess", header: copy.columnShareAccess, width: "176px" },
  { key: "status", header: copy.columnStatus },
  ...(sharesAnything.value ? [{ key: "access", header: copy.columnAccess }] : []),
  { key: "actions", header: "", srHeader: copy.columnActions, align: "end" as const, width: "96px" },
])

const limitColumns: Column<TeamLimit>[] = [
  { key: "scope", header: copy.columnScope },
  { key: "window", header: copy.window, width: "112px" },
  { key: "usage", header: copy.usage, numeric: true },
  { key: "reset", header: copy.resetTime },
]
</script>

<template>
  <div class="shared-tab split">
    <AppCard class="pool" fill flush>
      <DataTable v-if="rows.length" :columns="columns" :rows="rows" :row-key="share => share.accountId" :caption="copy.sharedCaption(teamName)">
        <template #cell-account="{ row }">
          <span class="account">{{ row.label }}</span>
        </template>

        <template #cell-provider="{ row }">
          <span class="provider">
            <Badge>{{ row.kind === "account" ? names.provider(row.provider) : row.kind === "cli" ? copy.cli : copy.custom }}</Badge>
            <code v-if="row.kind !== 'account'" class="prefix">{{ row.provider }}/*</code>
          </span>
        </template>

        <template #cell-sharedBy="{ row }">
          <span class="sharer">
            <span>{{ row.sharedBy.label }}</span>
            <Badge v-if="row.mine">{{ copy.you }}</Badge>
          </span>
        </template>

        <template #cell-shareAccess="{ row }">
          <div v-if="row.mine" class="access-control" :aria-busy="row.accountId in accessing || undefined">
            <Segmented
              size="sm"
              :model-value="accessOf(row)"
              :options="accessOptions"
              :label="copy.accessName(row.label)"
              @update:model-value="value => onAccess(row, value)"
            />
            <span v-if="accessFailures[row.accountId]" class="switch-failure" role="alert">{{ accessFailures[row.accountId] }}</span>
          </div>
          <span v-else>{{ copy.access[row.access] }}</span>
        </template>

        <template #cell-status="{ row }">
          <div class="status-cell">
            <!-- First in the cell on every own row, so the switches line up down the column. -->
            <ShareSwitch
              v-if="row.mine"
              :checked="switching[row.accountId] ?? row.on"
              :busy="row.accountId in switching"
              :label="copy.sharing"
              :name="copy.sharingName(row.label, teamName)"
              @change="on => emit('switch', row, on)"
            />
            <span v-if="row.mine && !row.on && row.offSince" class="reason">{{ copy.offSinceTeam(shortDate(row.offSince)) }}</span>
            <span v-if="switchFailures[row.accountId]" class="switch-failure" role="alert">{{ switchFailures[row.accountId] }}</span>
            <template v-if="showsStatus(row)">
              <span class="status" :class="statusView(row).tone">
                <span class="dot" aria-hidden="true" />
                <span class="status-label">{{ statusView(row).label }}</span>
              </span>
              <span v-if="statusView(row).reason" class="reason">{{ statusView(row).reason }}</span>
            </template>
            <span v-for="(cap, index) in row.caps" :key="cap.id" class="cap">
              <CapMeter :percent="capPercent(cap)" :label="copy.capOn(row.label)" />
              <span class="cap-words">{{ capWords(cap) }}</span>
              <AppButton
                v-if="row.mine && index === row.caps.length - 1"
                class="wide-only"
                size="sm"
                variant="ghost"
                icon-only
                :label="copy.editCapOn(row.label)"
                @click="emit('cap', row)"
              >
                <template #icon><ActionIcon name="edit" /></template>
              </AppButton>
            </span>
            <button v-if="row.mine && !row.caps.length" type="button" class="set-cap wide-only" :aria-label="copy.setCapOn(row.label)" @click="emit('cap', row)">
              <ActionIcon name="plus" />
              <span>{{ copy.setCap }}</span>
            </button>
          </div>
        </template>

        <template #cell-access="{ row }">
          <div v-if="!row.mine" class="access-cell" />
          <div v-else-if="row.access === 'public'" class="access-cell">
            <span>{{ copy.accessEveryone }}</span>
            <span v-for="userId in row.shadowedFor ?? []" :key="userId" class="shadow-note">{{ copy.usesOwn(personLabel(userId, members), row.provider) }}</span>
          </div>
          <div v-else class="access-cell">
            <DetailsPopover v-if="accessFor(row, members).length" :label="copy.accessFor(row.label)">
              <template #trigger>{{ accessFor(row, members).map(entry => entry.member.name || entry.member.email).join(", ") }}</template>
              <ul class="access-list">
                <li v-for="entry in accessFor(row, members)" :key="entry.member.userId">
                  <p class="access-name">{{ entry.member.name || entry.member.email }}</p>
                  <p v-for="limit in entry.limits" :key="limit.id" class="access-limit">{{ limitSentence(limit, names) }}</p>
                  <p v-if="entry.shadowed" class="shadow-note">{{ copy.usesOwn(entry.member.name || entry.member.email, row.provider) }}</p>
                </li>
              </ul>
            </DetailsPopover>
            <span v-else class="muted">{{ copy.accessNone }}</span>
            <span v-for="userId in row.shadowedFor ?? []" :key="userId" class="shadow-note">{{ copy.usesOwn(personLabel(userId, members), row.provider) }}</span>
          </div>
        </template>

        <template #cell-actions="{ row }">
          <div class="actions">
            <!-- On a phone the row is a card and the cap control joins its actions. -->
            <button v-if="row.mine && !row.caps.length" type="button" class="set-cap narrow-only" :aria-label="copy.setCapOn(row.label)" @click="emit('cap', row)">
              <ActionIcon name="plus" />
              <span>{{ copy.setCap }}</span>
            </button>
            <AppButton v-if="row.mine && row.caps.length" class="narrow-only" size="sm" variant="ghost" icon-only :label="copy.editCapOn(row.label)" @click="emit('cap', row)">
              <template #icon><ActionIcon name="edit" /></template>
            </AppButton>
            <span class="push" />
            <AppButton v-if="canSeeUsage(row, isOwner)" size="sm" variant="ghost" icon-only :label="copy.whoUsedOn(row.label)" @click="emit('whoUsed', row)">
              <template #icon><UsageGlyph /></template>
            </AppButton>
            <AppButton
              v-if="canRemove(row, isOwner)"
              size="sm"
              variant="danger"
              icon-only
              :label="copy.removeFromTeam(row.label)"
              :loading="busy === `share:${row.accountId}`"
              @click="emit('remove', row)"
            >
              <template #icon><ActionIcon name="trash" /></template>
            </AppButton>
          </div>
        </template>
      </DataTable>

      <EmptyState v-else :title="copy.sharedEmptyTitle">
        <template #action>
          <AppButton size="sm" @click="emit('share')">
            <template #icon><ActionIcon name="plus" /></template>
            {{ copy.share }}
          </AppButton>
        </template>
      </EmptyState>
    </AppCard>

    <AppCard class="mine" :title="copy.yourLimits" flush fill>
      <DataTable v-if="limits.length" :columns="limitColumns" :rows="limits" :row-key="limit => limit.id" :caption="copy.yourLimitsCaption(teamName)">
        <template #cell-scope="{ row }">
          <span class="scope">
            <span>{{ scopeWords(row.scope, names) }}</span>
            <Badge v-if="namesOffShare(row.scope, shares)">{{ copy.status.sharingOff }}</Badge>
          </span>
        </template>
        <template #cell-window="{ row }">{{ intervalWords(row.interval) }}</template>
        <template #cell-usage="{ row }">{{ usageWords(row) }}</template>
        <!-- The column names it, so the cell is the date alone. -->
        <template #cell-reset="{ row }">{{ row.kind === "unlimited" ? "" : row.nextResetAt ? resetDate(row.nextResetAt) : copy.neverResets }}</template>
      </DataTable>
      <EmptyState v-else compact :title="copy.limitsEmpty" />
    </AppCard>
  </div>
</template>

<style scoped>
/*
 * The tab fills the page's bounded panel. The pool and the caller's limits are
 * two datasets, each sized to its rows and each scrolling inside its own card
 * once the two no longer fit together.
 */
.shared-tab {
  display: flex;
  flex-direction: column;
  gap: var(--space-4);
  flex: 1;
  min-height: 0;
}

.pool {
  flex: 1;
}

.split .pool,
.split .mine {
  flex: 0 1 auto;
  height: auto;
}

.account {
  color: var(--text);
  font-weight: var(--weight-medium);
  overflow-wrap: break-word;
}

.provider,
.sharer {
  display: inline-flex;
  align-items: center;
  gap: var(--space-2);
  white-space: nowrap;
}

.prefix {
  font-family: var(--mono);
  font-size: var(--text-xs);
  color: var(--text-secondary);
}

.access-control {
  display: flex;
  flex-direction: column;
  align-items: flex-start;
  gap: var(--space-1);
}

.status-cell,
.access-cell {
  display: flex;
  flex-direction: column;
  align-items: flex-start;
  gap: var(--space-1);
  min-width: 0;
}

.status {
  display: inline-flex;
  align-items: center;
  gap: var(--space-2);
}

.dot {
  width: 7px;
  height: 7px;
  border-radius: var(--radius-full);
  background: var(--muted);
}

.ok .dot {
  background: var(--ok);
}

.warn .dot {
  background: var(--warn);
}

/* Sharing off: an outlined dot, apart from the filled muted of a gate. */
.off .dot {
  box-sizing: border-box;
  border: 1.5px solid var(--muted);
  background: transparent;
}

.switch-failure {
  font-size: var(--text-xs);
  color: var(--danger);
}

.scope {
  display: inline-flex;
  align-items: center;
  gap: var(--space-2);
  flex-wrap: wrap;
}

.status-label {
  font-size: var(--text-xs);
  font-weight: var(--weight-medium);
  color: var(--text);
}

.reason,
.cap-words {
  font-size: var(--text-xs);
  color: var(--text-secondary);
}

/* One line per cap: the amount and its window read as one figure. */
.cap-words {
  white-space: nowrap;
}

.cap {
  display: inline-flex;
  align-items: center;
  gap: var(--space-2);
  min-height: 20px;
}

/* The pencil rides the cap line at text height rather than a full control's. */
.cap :deep(.btn) {
  width: 20px;
  height: 20px;
}

.cap :deep(.btn svg) {
  width: 12px;
  height: 12px;
}

.set-cap {
  display: inline-flex;
  align-items: center;
  gap: var(--space-1);
  padding: 0;
  border: none;
  background: transparent;
  color: var(--text-secondary);
  font: inherit;
  font-size: var(--text-xs);
  font-weight: var(--weight-medium);
  cursor: pointer;
  transition: color var(--duration-fast) var(--ease);
}

.set-cap:hover {
  color: var(--text);
}

.set-cap svg {
  width: 12px;
  height: 12px;
}

.set-cap:focus-visible {
  outline: 2px solid var(--ring-border);
  outline-offset: 2px;
  border-radius: var(--radius-xs);
}

.muted {
  color: var(--muted);
}

.shadow-note {
  max-width: 180px;
  font-size: var(--text-xs);
  color: var(--warn);
}

.access-list {
  margin: 0;
  padding: 0;
  list-style: none;
}

.access-list li + li {
  margin-top: var(--space-3);
  padding-top: var(--space-3);
  border-top: 1px solid var(--border);
}

.access-list p {
  margin: 0;
  font-size: var(--text-sm);
  color: var(--text-secondary);
  overflow-wrap: anywhere;
}

.access-list .access-name {
  margin-bottom: var(--space-1);
  font-weight: var(--weight-medium);
  color: var(--text);
}

.actions {
  display: flex;
  align-items: center;
  justify-content: flex-end;
  gap: var(--space-1);
}

.push,
.narrow-only {
  display: none;
}

/* A phone has no room for two bounded regions: a member's two cards take
   their full height and the content region scrolls past them. */
@media (max-width: 640px) {
  .split {
    flex: none;
  }

  .split .pool,
  .split .mine {
    flex: none;
  }
}

/* Below DataTable's card breakpoint: each row is a card of labelled fields,
   and the action cell is its last line, so it carries no label of its own. */
@media (max-width: 768px) {
  .wide-only {
    display: none;
  }

  .narrow-only {
    display: inline-flex;
  }

  .push {
    display: block;
    flex: 1;
  }

  .actions {
    width: 100%;
    padding-top: var(--space-2);
  }

  /* A row with nothing to act on ends at its last field. */
  .actions:not(:has(button)) {
    display: none;
  }

  /* Another sharer's row lists no members, so its card leaves that field out. */
  :deep(td:has(.access-cell:empty)) {
    display: none;
  }

  :deep(td.end::before) {
    display: none;
  }

  .status-cell,
  .access-cell {
    align-items: flex-end;
    text-align: right;
  }
}
</style>
