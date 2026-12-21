<script setup lang="ts">
/**
 * The Members tab (docs/teams.md § Web): who is in the team and what each
 * person shares, and for a viewer who shares something the limits they give
 * each person in their own pool, with current usage. Pending invitations are
 * extra rows here rather than a second list below, so the tab stays one
 * bounded region (docs/admin-ui.md § Anti-scroll rules). A member sees
 * only their own row's shares and no invitations.
 */
import { computed } from "vue"
import AppButton from "@/components/ui/AppButton.vue"
import ActionIcon from "@/components/ui/ActionIcon.vue"
import AppCard from "@/components/ui/AppCard.vue"
import Badge from "@/components/ui/Badge.vue"
import ActionMenu, { type MenuItem } from "@/components/ui/ActionMenu.vue"
import DataTable, { type Column } from "@/components/ui/DataTable.vue"
import { teamCopy as copy } from "../i18n/copy"
import LimitDetails from "./LimitDetails.vue"
import { memberActions, showsSharesOf, sortShares, type MemberAction } from "./shares"
import { type ScopeNames } from "./summary"
import type { TeamInvite, TeamMember, TeamShare } from "./client"

/** One row of the table: a member, or an invitation nobody has claimed yet. */
type Row =
  | { key: string; kind: "member"; member: TeamMember }
  | { key: string; kind: "invite"; invite: TeamInvite }

const props = defineProps<{
  members: TeamMember[]
  invites: TeamInvite[]
  shares: TeamShare[]
  isOwner: boolean
  names: ScopeNames
  myId: string | null
  busy: string
}>()

const emit = defineEmits<{
  limits: [TeamMember]
  shares: [TeamMember]
  remove: [TeamMember]
  revoke: [TeamInvite]
}>()

const rows = computed<Row[]>(() => [
  ...props.members.map(member => ({ key: `m:${member.userId}`, kind: "member" as const, member })),
  ...(props.isOwner ? props.invites.map(invite => ({ key: `i:${invite.id}`, kind: "invite" as const, invite })) : []),
])

const columns = computed<Column<Row>[]>(() => [
  { key: "member", header: copy.columnMember },
  { key: "role", header: copy.columnRole, width: "120px" },
  { key: "shares", header: copy.columnShares },
  ...(viewerShares.value > 0 ? [{ key: "limits", header: copy.columnLimits }] : []),
  // Every viewer has at least their own row's Edit, so the column is always there.
  { key: "actions", header: "", srHeader: copy.columnActions, align: "end" as const, width: "96px" },
])

const viewer = computed(() => ({ id: props.myId, isOwner: props.isOwner }))
/** How much the viewer shares: with nothing in their pool there are no limits to give. */
const viewerShares = computed(() => props.shares.filter(share => share.mine).length)

/** What each person shares, by label, in the order the pool lists them. */
const sharesOf = computed(() => {
  const byUser = new Map<string, string[]>()
  for (const share of sortShares(props.shares)) {
    byUser.set(share.sharedBy.userId, [...(byUser.get(share.sharedBy.userId) ?? []), share.label])
  }
  return byUser
})

const nameOf = (row: Row) => (row.kind === "member" ? row.member.name || row.member.email : row.invite.email)

/* Removing a member destroys their limits, so it keeps its word in the danger
   tone (docs/admin-ui.md § Component primitives). Which items a row has
   is `memberActions`. */
const itemLabel: Record<MemberAction, MenuItem> = {
  limits: { key: "limits", label: copy.limits },
  shares: { key: "shares", label: copy.shares },
  remove: { key: "remove", label: copy.remove, tone: "danger" },
}

const itemsFor = (member: TeamMember): MenuItem[] =>
  memberActions(member, viewer.value, sharesOf.value.get(member.userId)?.length ?? 0, viewerShares.value).map(action => itemLabel[action])

function onSelect(member: TeamMember, key: string) {
  if (key === "limits") emit("limits", member)
  else if (key === "shares") emit("shares", member)
  else if (key === "remove") emit("remove", member)
}
</script>

<template>
  <AppCard fill flush>
    <DataTable :columns="columns" :rows="rows" :row-key="row => row.key" :caption="copy.membersCaption">
      <template #cell-member="{ row }">
        <span class="who" :class="{ pending: row.kind === 'invite' }">
          <span class="name">{{ nameOf(row) }}</span>
          <Badge v-if="row.kind === 'member' && row.member.userId === myId">{{ copy.you }}</Badge>
        </span>
        <span v-if="row.kind === 'member' && row.member.name" class="email">{{ row.member.email }}</span>
      </template>

      <template #cell-role="{ row }">
        <span :class="{ pending: row.kind === 'invite' }">
          {{ row.kind === "invite" ? copy.invited : row.member.role === "owner" ? copy.owner : copy.member }}
        </span>
      </template>

      <template #cell-shares="{ row }">
        <!-- A member reads only their own row's shares; the others' stay blank, not "none". -->
        <template v-if="row.kind === 'invite' || showsSharesOf(row.member, viewer)">
          <span v-if="row.kind === 'member' && sharesOf.get(row.member.userId)?.length" class="shares">{{ sharesOf.get(row.member.userId)!.join(", ") }}</span>
          <span v-else class="pending">{{ copy.none }}</span>
        </template>
        <span v-else class="hidden-shares" />
      </template>

      <template #cell-limits="{ row }">
        <!-- Nobody limits themselves: the viewer's own row has nothing in their pool. -->
        <LimitDetails v-if="row.kind === 'member' && row.member.userId !== myId" :limits="row.member.limits" :names="names" />
        <span v-else class="pending">{{ copy.none }}</span>
      </template>

      <template #cell-actions="{ row }">
        <div class="actions">
          <ActionMenu
            v-if="row.kind === 'member' && itemsFor(row.member).length"
            class="edit"
            align="end"
            :items="itemsFor(row.member)"
            :loading="busy === `limits:${row.member.userId}` || busy === `member:${row.member.userId}`"
            @select="onSelect(row.member, $event)"
          >
            <ActionIcon name="edit" />
            <span>{{ copy.edit }}</span>
            <span class="sr-only">{{ copy.editFor(nameOf(row)) }}</span>
          </ActionMenu>
          <AppButton
            v-else-if="row.kind === 'invite'"
            size="sm"
            variant="danger"
            :label="copy.revokeInvite(row.invite.email)"
            :loading="busy === `invite:${row.invite.id}`"
            @click="emit('revoke', row.invite)"
          >{{ copy.revoke }}</AppButton>
        </div>
      </template>
    </DataTable>
  </AppCard>
</template>

<style scoped>
/* Below DataTable's card breakpoint a row is a card of labelled fields: a
   field this viewer may not read, and an action cell with nothing in it, drop
   out of the card rather than leave a bare label. */
@media (max-width: 768px) {
  :deep(td:has(> .hidden-shares)),
  :deep(td.end:not(:has(button))) {
    display: none;
  }

  /* The Edit control names itself, so its cell carries no label of its own. */
  :deep(td.end::before) {
    display: none;
  }

  .actions {
    width: 100%;
  }
}

.shares {
  overflow-wrap: anywhere;
}

.who {
  display: flex;
  align-items: center;
  gap: var(--space-2);
  min-width: 0;
}

.name {
  color: var(--text);
  overflow-wrap: anywhere;
}

.email {
  display: block;
  color: var(--muted);
  overflow-wrap: anywhere;
}

/* An invitation is not yet a member: the row reads one tone down until it is. */
.pending,
.pending .name {
  color: var(--muted);
}

.actions {
  display: flex;
  align-items: center;
  justify-content: flex-end;
  gap: var(--space-2);
}

/* Dressed as a small ghost button, so the one Edit reads as the same
   control family as Revoke beside it: AppButton's `sm`
   height and its `--radius-control` corners (docs/admin-ui.md § One
   control spec). The trigger is ActionMenu's own element, hence `:deep`. */
:deep(.edit) {
  gap: var(--space-1);
  height: 28px;
  padding: 0 var(--space-2);
  border-radius: var(--radius-control);
  color: var(--text-secondary);
  font-size: var(--text-xs);
  font-weight: var(--weight-medium);
  transition:
    background var(--duration-fast) var(--ease),
    color var(--duration-fast) var(--ease);
}

:deep(.edit:hover),
:deep(.edit[aria-expanded="true"]) {
  background: var(--hover);
  color: var(--text);
}

:deep(.edit svg) {
  width: 14px;
  height: 14px;
}
</style>
