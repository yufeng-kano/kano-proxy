<script setup lang="ts">
/**
 * The sharing switch on the Providers page (docs/teams.md § Web, Providers
 * page), mounted by the core's `providerRowAccessory` on the viewer's own
 * builtin account rows, endpoint cards and CLI provider rows. Only a row already in the team's
 * shares gets the line; adding one stays on the Team page, behind the terms
 * warning. It reads the same cached team state as the Team page and writes
 * through the same route and per-row write state.
 */
import { computed, onMounted, ref, watch } from "vue"
import { teamCopy as copy } from "../i18n/copy"
import ShareSwitch from "./ShareSwitch.vue"
import { useTeam } from "./state"
import { shortDate } from "./time"

/** The core's `ProviderRowAccessoryProps`. */
const props = defineProps<{ provider: string; accountId: string; label: string }>()

const { data, switching, switchFailures, load, setSharing } = useTeam()
const teamName = computed(() => data.value?.team?.name ?? "")
const share = computed(() => (teamName.value ? data.value?.shares.find(row => row.accountId === props.accountId && row.mine) : undefined))
/** A 404's line. It takes the switch's place once the refreshed state drops the row, until the page is left. */
const gone = ref("")
watch(share, value => { if (value) gone.value = "" })

async function onChange(on: boolean) {
  gone.value = await setSharing(props.accountId, props.label, on)
}

// Cache-first: inside the team TTL a page of rows costs no request.
onMounted(() => { void load() })
</script>

<template>
  <div v-if="share || gone" class="sharing-line">
    <ShareSwitch
      v-if="share"
      class="switch"
      :checked="switching[accountId] ?? share.on"
      :busy="accountId in switching"
      :label="copy.sharingWith(teamName)"
      :name="copy.sharingWithName(teamName, label)"
      @change="onChange"
    />
    <p v-if="share && !share.on && share.offSince" class="note">{{ copy.offSinceOwn(shortDate(share.offSince)) }}</p>
    <p v-if="switchFailures[accountId] || gone" class="failure" role="alert">{{ switchFailures[accountId] || gone }}</p>
  </div>
</template>

<style scoped>
.sharing-line {
  display: flex;
  flex-direction: column;
  align-items: flex-start;
  gap: var(--space-1);
  min-width: 0;
}

.note,
.failure {
  margin: 0;
  font-size: var(--text-xs);
  color: var(--text-secondary);
}

.failure {
  color: var(--danger);
}

/* A phone gives the line the card's width: label at the left, switch at the right. */
@media (max-width: 640px) {
  .sharing-line {
    align-items: stretch;
  }

  .sharing-line .switch {
    flex-direction: row-reverse;
    justify-content: space-between;
    min-height: 40px;
  }
}
</style>
