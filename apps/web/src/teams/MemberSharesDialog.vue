<script setup lang="ts">
/**
 * Member shares (docs/teams.md § Web "Dialogs"): the owner's view of one
 * member's shares, each with the same Remove as the Shared tab's trash. The
 * page owns the confirmation and the write; this lists what the page's latest
 * read holds, so a removed share drops out on its own.
 */
import { computed } from "vue"
import AppButton from "@/components/ui/AppButton.vue"
import ActionIcon from "@/components/ui/ActionIcon.vue"
import Badge from "@/components/ui/Badge.vue"
import EmptyState from "@/components/ui/EmptyState.vue"
import Modal from "@/components/ui/Modal.vue"
import { teamCopy as copy } from "../i18n/copy"
import { sharesBy } from "./shares"
import type { ScopeNames } from "./summary"
import type { TeamMember, TeamShare } from "./client"

const props = defineProps<{
  member: TeamMember
  shares: TeamShare[]
  names: ScopeNames
  busy: string
}>()

const emit = defineEmits<{ close: []; remove: [TeamShare] }>()

const who = computed(() => props.member.name || props.member.email)
const rows = computed(() => sharesBy(props.shares, props.member.userId))
</script>

<template>
  <Modal :title="copy.memberSharesTitle(who)" size="sm" @close="emit('close')">
    <div class="body">
      <template v-if="rows.length">
        <ul class="list">
          <li v-for="share in rows" :key="share.accountId" class="row">
            <div class="main">
              <span class="label">{{ share.label }}</span>
              <span class="provider">
                <Badge>{{ share.kind === "account" ? names.provider(share.provider) : share.kind === "cli" ? copy.cli : copy.custom }}</Badge>
                <code v-if="share.kind !== 'account'" class="prefix">{{ share.provider }}/*</code>
                <Badge v-if="!share.on">{{ copy.status.sharingOff }}</Badge>
              </span>
            </div>
            <AppButton
              size="sm"
              variant="danger"
              icon-only
              :label="copy.removeFromTeam(share.label)"
              :loading="busy === `share:${share.accountId}`"
              @click="emit('remove', share)"
            >
              <template #icon><ActionIcon name="trash" /></template>
            </AppButton>
          </li>
        </ul>
      </template>
      <EmptyState v-else compact :title="copy.memberSharesEmpty" />
    </div>
  </Modal>
</template>

<style scoped>
.body {
  display: flex;
  flex-direction: column;
  gap: var(--space-3);
}

/* Bounded like the Share dialog's checklist, so a long list scrolls inside the dialog. */
.list {
  margin: 0;
  padding: 0;
  list-style: none;
  max-height: 50vh;
  overflow-y: auto;
  overscroll-behavior: contain;
}

.row {
  display: flex;
  align-items: center;
  justify-content: space-between;
  gap: var(--space-3);
  padding: var(--space-3) 0;
}

.row + .row {
  border-top: 1px solid var(--border);
}

.main {
  display: flex;
  flex-direction: column;
  gap: var(--space-1);
  min-width: 0;
}

.label {
  color: var(--text);
  font-weight: var(--weight-medium);
  overflow-wrap: anywhere;
}

.provider {
  display: inline-flex;
  align-items: center;
  gap: var(--space-2);
  flex-wrap: wrap;
}

.prefix {
  font-family: var(--mono);
  font-size: var(--text-xs);
  color: var(--text-secondary);
}
</style>
