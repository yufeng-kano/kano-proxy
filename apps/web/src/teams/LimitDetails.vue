<script setup lang="ts">
/** The members table's Limits cell: the rows in the viewer's pool, summarised, and every row behind it. */
import type { TeamLimit } from "./client"
import DetailsPopover from "./DetailsPopover.vue"
import { limitSentence, limitsSummary, resetWords, usageWords, type ScopeNames } from "./summary"
import { teamCopy as copy } from "../i18n/copy"
defineProps<{ limits: TeamLimit[]; names: ScopeNames }>()
</script>

<template>
  <span v-if="!limits.length">{{ copy.noLimits }}</span>
  <DetailsPopover v-else :label="copy.limits">
    <template #trigger>{{ limitsSummary(limits, names) }}</template>
    <ul class="details-list">
      <li v-for="limit in limits" :key="limit.id">
        <p>{{ limitSentence(limit, names) }}</p>
        <p class="usage">{{ usageWords(limit) }}</p>
        <p v-if="resetWords(limit)" class="reset">{{ resetWords(limit) }}</p>
      </li>
    </ul>
  </DetailsPopover>
</template>

<style scoped>
.details-list { list-style: none; margin: 0; padding: 0; }
li + li { border-top: 1px solid var(--border); margin-top: var(--space-3); padding-top: var(--space-3); }
p { margin: 0; font-size: var(--text-sm); overflow-wrap: anywhere; color: var(--text); }
.usage { margin-top: var(--space-1); font-variant-numeric: tabular-nums; }
.reset { margin-top: var(--space-1); font-size: var(--text-xs); color: var(--muted); }
</style>
