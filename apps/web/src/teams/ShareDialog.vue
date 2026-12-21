<script setup lang="ts">
/**
 * What the caller shares with the team (docs/teams.md HTTP PUT
 * /api/team/shares): their own builtin accounts, custom endpoints and CLI
 * providers. A lent CLI provider answers only while its sharer's CLI is
 * connected, the same as for its sharer. The body is the full list of the caller's own shares, so the dialog holds
 * the whole checklist and saves it in one write. A new share starts on and
 * Restricted; a kept one keeps its switch and access. A slug another member's
 * share already holds refuses the whole write; the dialog stays open and
 * marks each refused endpoint or CLI provider.
 */
import { computed, onMounted, ref } from "vue"
import AppButton from "@/components/ui/AppButton.vue"
import Badge from "@/components/ui/Badge.vue"
import Banner from "@/components/ui/Banner.vue"
import EmptyState from "@/components/ui/EmptyState.vue"
import Modal from "@/components/ui/Modal.vue"
import TextInput from "@/components/ui/TextInput.vue"
import { PROVIDER_NAME_KEY, useI18n } from "@/i18n"
import { PROVIDER_IDS, type ProviderId } from "@/types"
import { teamCopy as copy } from "../i18n/copy"
import { dropsWords } from "./shares"
import {
  ShareConflictError,
  listCliProviders,
  listOwnEndpoints,
  listProviderAccounts,
  setShares,
  type CliProviderRow,
  type OwnEndpoint,
  type ProviderAccount,
  type ShareConflict,
  type TeamShare,
} from "./client"

/** Above this many rows the list is no longer scannable without a filter. */
const SEARCH_THRESHOLD = 8

const { t } = useI18n()

const props = defineProps<{
  capture: () => () => boolean
  teamName: string
  shares: TeamShare[]
}>()

const emit = defineEmits<{ close: []; saved: [] }>()

const accounts = ref<{ provider: ProviderId; accounts: ProviderAccount[] }[]>([])
const endpoints = ref<OwnEndpoint[]>([])
const cli = ref<CliProviderRow[]>([])
const loading = ref(true)
const loaded = ref(false)
const error = ref("")
const saving = ref(false)
const conflicts = ref<ShareConflict[]>([])

const mine = computed(() => props.shares.filter(share => share.mine))
const mineById = computed(() => new Map(mine.value.map(share => [share.accountId, share])))
const picked = ref<string[]>(mine.value.map(share => share.accountId))
const query = ref("")

/** Shareable endpoints and CLI providers need their account row; one without it has nothing to name. */
const shareableEndpoints = computed(() => endpoints.value.filter(endpoint => endpoint.account_id))
const shareableCli = computed(() => cli.value.filter(provider => provider.account_id))
const total = computed(() => accounts.value.reduce((sum, group) => sum + group.accounts.length, 0) + shareableEndpoints.value.length + shareableCli.value.length)
const trimmed = computed(() => query.value.trim().toLowerCase())
const matches = (...texts: string[]) => !trimmed.value || texts.some(text => text.toLowerCase().includes(trimmed.value))

const shownAccounts = computed(() =>
  accounts.value
    .map(group => ({ provider: group.provider, accounts: group.accounts.filter(account => matches(account.label)) }))
    .filter(group => group.accounts.length > 0),
)
const shownEndpoints = computed(() => shareableEndpoints.value.filter(endpoint => matches(endpoint.name, endpoint.slug)))
const shownCli = computed(() => shareableCli.value.filter(provider => matches(provider.name, provider.slug)))
const nothingShown = computed(() => !shownAccounts.value.length && !shownEndpoints.value.length && !shownCli.value.length)

const dirty = computed(() => [...picked.value].sort().join(" ") !== mine.value.map(share => share.accountId).sort().join(" "))

/** Unticking a row the team already has: it leaves on Save, and so does what names it. */
function leaving(accountId: string): string | null {
  const share = mineById.value.get(accountId)
  if (!share || picked.value.includes(accountId)) return null
  return copy.leavesOnSave(dropsWords(share))
}

const conflictFor = (accountId: string) => conflicts.value.find(conflict => conflict.accountId === accountId) ?? null
/** A refused endpoint stays marked only while it is still ticked: unticking it is the fix. */
const openConflicts = computed(() => conflicts.value.filter(conflict => picked.value.includes(conflict.accountId)))
const conflictNames = computed(() =>
  openConflicts.value
    .map(conflict => [...endpoints.value, ...cli.value].find(row => row.account_id === conflict.accountId)?.name ?? conflict.slug)
    .join(", "),
)

async function loadAll() {
  const fresh = props.capture()
  loading.value = true
  error.value = ""
  try {
    const [builtin, custom, tunnels] = await Promise.all([
      Promise.all(
        PROVIDER_IDS.map(async provider => ({
          provider,
          // A row carrying `share` belongs to someone else's pool, so it is
          // not the caller's to share on (docs/teams.md Scope).
          accounts: (await listProviderAccounts(provider)).filter(account => !account.share),
        })),
      ),
      listOwnEndpoints(),
      listCliProviders(),
    ])
    if (!fresh()) return
    accounts.value = builtin.filter(group => group.accounts.length > 0)
    endpoints.value = custom
    cli.value = tunnels
    loaded.value = true
  } catch (e) {
    if (fresh()) error.value = e instanceof Error ? e.message : copy.shareLoadFailed
  } finally {
    if (fresh()) loading.value = false
  }
}

async function submit() {
  if (saving.value || !dirty.value) return
  const fresh = props.capture()
  saving.value = true
  error.value = ""
  try {
    await setShares(picked.value)
    if (!fresh()) return
    emit("saved")
    emit("close")
  } catch (e) {
    if (!fresh()) return
    if (e instanceof ShareConflictError) conflicts.value = e.conflicts
    else error.value = e instanceof Error ? e.message : copy.shareSaveFailed
  } finally {
    if (fresh()) saving.value = false
  }
}

onMounted(() => { void loadAll() })
</script>

<template>
  <Modal :title="copy.shareTitle(teamName)" size="md" @close="!saving && emit('close')">
    <div class="body">
      <!-- Plain anchor: /docs/ is the static docs site, outside the router. -->
      <Banner tone="warn">
        {{ copy.shareWarning }}
        <a class="inline-link" href="/docs/guide/risks" target="_blank" rel="noopener">{{ copy.shareWarningLink }}</a>
      </Banner>

      <label v-if="total > SEARCH_THRESHOLD" class="search">
        <span class="sr-only">{{ copy.shareSearch }}</span>
        <TextInput v-model="query" type="search" :placeholder="copy.shareSearch" :disabled="saving" />
      </label>

      <p v-if="loading" class="note" role="status">{{ copy.loading }}</p>

      <EmptyState v-else-if="loaded && !total" compact :title="copy.sharedEmptyTitle" />

      <p v-else-if="loaded && nothingShown" class="note">{{ copy.shareNoMatch(query.trim()) }}</p>

      <div v-else-if="loaded" class="list">
        <section v-for="group in shownAccounts" :key="group.provider" class="group">
          <h3 class="group-name">{{ t(PROVIDER_NAME_KEY[group.provider]) }}</h3>
          <div v-for="account in group.accounts" :key="account.id" class="item">
            <label class="check">
              <input v-model="picked" type="checkbox" :value="account.id" :disabled="saving" />
              <span class="label">{{ account.label }}</span>
              <Badge v-if="mineById.has(account.id)">{{ mineById.get(account.id)!.on ? copy.sharedBadge : copy.status.sharingOff }}</Badge>
            </label>
            <p v-if="leaving(account.id)" class="line warn">{{ leaving(account.id) }}</p>
          </div>
        </section>

        <section v-if="shownEndpoints.length" class="group">
          <h3 class="group-name">{{ copy.customEndpoints }}</h3>
          <div v-for="endpoint in shownEndpoints" :key="endpoint.id" class="item">
            <label class="check">
              <input v-model="picked" type="checkbox" :value="endpoint.account_id" :disabled="saving" />
              <span class="label">{{ endpoint.name }}</span>
              <code class="prefix">{{ endpoint.slug }}/*</code>
              <Badge>{{ copy.formats[endpoint.format] ?? endpoint.format }}</Badge>
              <Badge v-if="mineById.has(endpoint.account_id!)">{{ mineById.get(endpoint.account_id!)!.on ? copy.sharedBadge : copy.status.sharingOff }}</Badge>
            </label>
            <p v-if="leaving(endpoint.account_id!)" class="line warn">{{ leaving(endpoint.account_id!) }}</p>
            <p v-if="conflictFor(endpoint.account_id!) && picked.includes(endpoint.account_id!)" class="line danger">
              {{ copy.conflictLine(conflictFor(endpoint.account_id!)!.sharedBy, conflictFor(endpoint.account_id!)!.slug) }}
              {{ copy.conflictFix.before }}<RouterLink class="inline-link" to="/providers">{{ copy.conflictFix.link }}</RouterLink>{{ copy.conflictFix.after }}
            </p>
          </div>
        </section>

        <section v-if="shownCli.length" class="group">
          <h3 class="group-name">{{ copy.cli }}</h3>
          <div v-for="provider in shownCli" :key="provider.id" class="item">
            <label class="check">
              <input v-model="picked" type="checkbox" :value="provider.account_id" :disabled="saving" />
              <span class="label">{{ provider.name }}</span>
              <code class="prefix">{{ provider.slug }}/*</code>
              <Badge>{{ copy.formats[provider.format] ?? provider.format }}</Badge>
              <Badge v-if="mineById.has(provider.account_id!)">{{ mineById.get(provider.account_id!)!.on ? copy.sharedBadge : copy.status.sharingOff }}</Badge>
            </label>
            <p v-if="leaving(provider.account_id!)" class="line warn">{{ leaving(provider.account_id!) }}</p>
            <p v-if="conflictFor(provider.account_id!) && picked.includes(provider.account_id!)" class="line danger">
              <!-- A CLI slug is immutable, so unticking is the only fix and the summary says so. -->
              {{ copy.conflictLine(conflictFor(provider.account_id!)!.sharedBy, conflictFor(provider.account_id!)!.slug) }}
            </p>
            <p class="line">{{ copy.cliNote }}</p>
          </div>
        </section>
      </div>

      <Banner v-if="openConflicts.length" tone="error">{{ copy.conflictSummary(conflictNames) }}</Banner>

      <Banner v-if="error" tone="error">
        {{ error }}
        <template v-if="!loaded" #actions>
          <AppButton size="sm" variant="ghost" :loading="loading" @click="loadAll">{{ copy.retry }}</AppButton>
        </template>
      </Banner>
    </div>

    <template #footer>
      <AppButton variant="ghost" :disabled="saving" @click="emit('close')">{{ copy.cancel }}</AppButton>
      <AppButton variant="primary" :disabled="!dirty" :loading="saving" @click="submit">{{ copy.save }}</AppButton>
    </template>
  </Modal>
</template>

<style scoped>
.inline-link {
  color: inherit;
  text-decoration: underline;
  text-underline-offset: 2px;
}

.body {
  display: flex;
  flex-direction: column;
  gap: var(--space-4);
  min-height: 0;
}

.search {
  display: block;
}

/* The checklist is the only thing here long enough to need bounding, so it
   owns the scrollbar and the search field above it stays put. */
.list {
  min-height: 0;
  max-height: min(400px, 46dvh);
  overflow-y: auto;
  overscroll-behavior: contain;
}

.group + .group {
  margin-top: var(--space-5);
}

.group-name {
  margin: 0 0 var(--space-1);
  font-size: var(--text-xs);
  font-weight: var(--weight-semibold);
  color: var(--text-secondary);
}

.item {
  padding: var(--space-2) 0;
}

.check {
  display: flex;
  align-items: center;
  flex-wrap: wrap;
  gap: var(--space-2);
  font-size: var(--text-sm);
  color: var(--text);
  cursor: pointer;
}

.label {
  overflow-wrap: anywhere;
}

.prefix {
  font-family: var(--mono);
  font-size: var(--text-xs);
  color: var(--text-secondary);
}

/* Lines under a row align with its label, past the checkbox. */
.line {
  margin: 2px 0 0 calc(13px + var(--space-2));
  font-size: var(--text-xs);
  color: var(--muted);
  line-height: 1.6;
}

.line.warn {
  color: var(--warn);
}

.line.danger {
  color: var(--danger);
}

.note {
  margin: 0;
  font-size: var(--text-sm);
  color: var(--muted);
  line-height: 1.6;
}
</style>
