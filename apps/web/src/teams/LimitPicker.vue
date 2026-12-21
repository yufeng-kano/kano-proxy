<script setup lang="ts">
/**
 * Adds one limit row in the viewer's own pool, one question at a time
 * (docs/teams.md Limits): what it covers, which target, how much. The target
 * is always clicked from what the viewer shares and, for a model, from that
 * provider's live catalog -- typing an id is the fallback for an empty
 * catalog, never the path.
 */
import { computed, nextTick, onMounted, ref, watch } from "vue"
import AppButton from "@/components/ui/AppButton.vue"
import ActionIcon from "@/components/ui/ActionIcon.vue"
import Badge from "@/components/ui/Badge.vue"
import EmptyState from "@/components/ui/EmptyState.vue"
import FormField from "@/components/ui/FormField.vue"
import TextInput from "@/components/ui/TextInput.vue"
import { teamCopy as copy } from "../i18n/copy"
import LimitAmount from "./LimitAmount.vue"
import { COVERS, coverHasTarget, normalizeUpstreamModel, pickerTargets, useLimitPicker, type LimitCover } from "./picker"
import { amountWords, intervalWords, scopeWords, type ScopeNames } from "./summary"
import { formatScope, shareReset, type CatalogEntry, type LimitKind, type TeamLimitInput, type TeamMember, type TeamShare } from "./client"

const props = defineProps<{
  initial?: TeamLimitInput
  /** Kinds other rows of the edited scope already hold; an edit cannot take them. */
  takenKinds?: LimitKind[]
  /** Whose limit this is. */
  member: TeamMember
  /** The pool's sharer: the viewer, who writes only in their own pool. */
  viewerId: string
  /** The team's shares; only the viewer's own are offered. */
  shares: TeamShare[]
  names: ScopeNames
  /** The whole catalog; the picker narrows it to the selected account's provider. */
  models: CatalogEntry[]
  modelsLoading: boolean
  modelsError: string
  /** The dialog's sign-in guard: an answer that lands after a sign-in change is dropped. */
  capture: () => () => boolean
}>()

const emit = defineEmits<{ add: [TeamLimitInput]; cancel: []; share: []; loadModels: [force: boolean] }>()

const picker = useLimitPicker(props.viewerId, props.initial)
const { step, cover, accountId, kind, interval, ceiling, scope, draft } = picker

const COVER_LABEL: Record<LimitCover, string> = {
  pool: copy.coverPool,
  provider: copy.coverProvider,
  account: copy.coverAccount,
  model: copy.coverModel,
}

const kinds = (["requests", "usd", "unlimited"] as const).filter(value => !props.takenKinds?.includes(value))

/** Only what the viewer shares can be scoped. */
const targets = computed(() => pickerTargets(props.shares, props.member.userId))
const memberName = computed(() => props.member.name || props.member.email)
/** With nothing shared, three of the four covers have no target to offer. */
const ownShares = computed(() => targets.value.accounts.map(entry => entry.share))
const hasTarget = computed(() => coverHasTarget(cover.value, ownShares.value))
const selected = computed(() => props.shares.find(share => share.accountId === accountId.value) ?? null)

/* A limit on one account starts on that account's reset (docs/teams.md § Web); a pool or provider limit has none. */
const accountReset = ref<number | null>(null)
watch(
  () => selected.value?.accountId,
  async id => {
    accountReset.value = null
    if (!selected.value) return
    const fresh = props.capture()
    const at = await shareReset(selected.value)
    if (fresh() && selected.value?.accountId === id) accountReset.value = at
  },
  { immediate: true },
)

const search = ref("")
const typedModel = ref("")
const typedError = ref("")
/** The typed id is offered only once a retry came back empty too. */
const retried = ref(false)

const headingEl = ref<HTMLElement | null>(null)
const stepEl = ref<HTMLElement | null>(null)

const FOCUSABLE = 'button:not([disabled]), input:not([disabled]), [tabindex]:not([tabindex="-1"])'

/**
 * A step replaces the whole body, so the control the user just pressed is gone
 * by the time the next question is on screen. Focus follows the question: its
 * first control, or the heading when the step has none yet.
 */
async function focusStep() {
  await nextTick()
  const first = stepEl.value?.querySelector<HTMLElement>(FOCUSABLE)
  ;(first ?? headingEl.value)?.focus()
}

const catalogModels = computed(() => {
  const provider = selected.value?.provider
  return provider ? props.models.filter(entry => entry.provider === provider) : []
})

const matchedModels = computed(() => {
  const query = search.value.trim().toLowerCase()
  return query ? catalogModels.value.filter(entry => entry.upstream.toLowerCase().includes(query)) : catalogModels.value
})

const heading = computed(() => {
  if (step.value === "cover") return copy.coverQuestion
  if (step.value === "amount") return copy.amountQuestion
  if (cover.value === "provider") return copy.pickProvider
  if (cover.value === "account" || !selected.value) return copy.pickAccount
  return copy.pickModel(selected.value.label)
})

/** Reads the whole row back before it is added. */
const sentence = computed(() => {
  if (!scope.value) return ""
  if (kind.value === "unlimited") return copy.unlimitedSentence(scopeWords(formatScope(scope.value), props.names))
  const amount = draft.value ? amountWords(kind.value, draft.value.ceiling) : kind.value === "usd" ? copy.unitUsd : copy.unitRequests
  return copy.limitSentence(scopeWords(formatScope(scope.value), props.names), amount, intervalWords(interval.value))
})

/* The catalog is worth a request only once a model scope needs one. */
watch(
  () => cover.value === "model" && !!accountId.value,
  needed => {
    if (!needed) return
    search.value = ""
    typedModel.value = ""
    typedError.value = ""
    retried.value = false
    emit("loadModels", false)
  },
)

watch(typedModel, () => { typedError.value = "" })
/* The account halves step 2, and the catalog's arrival is what fills it. */
watch([step, accountId, () => props.modelsLoading], () => { void focusStep() })
onMounted(() => { void focusStep() })

function retry() {
  retried.value = true
  emit("loadModels", true)
}

function useTypedModel() {
  const value = normalizeUpstreamModel(typedModel.value, selected.value?.provider ?? "")
  if (!value) {
    typedError.value = copy.modelIdInvalid
    return
  }
  typedError.value = ""
  picker.chooseModel(value)
}

const amountRef = ref<InstanceType<typeof LimitAmount> | null>(null)
const canCommit = computed(() => !!amountRef.value?.canCommit)
defineExpose({ commit, canCommit })

function commit() {
  const row = amountRef.value?.finalize()
  if (row) emit("add", row)
}
</script>

<template>
  <div class="picker">
    <div class="head">
      <AppButton size="sm" variant="ghost" icon-only :label="copy.back" @click="initial || step === 'cover' ? emit('cancel') : picker.back()">
        <template #icon><ActionIcon name="chevron-left" /></template>
      </AppButton>
      <h3 ref="headingEl" class="head-title" tabindex="-1">{{ heading }}</h3>
    </div>

    <!-- Wraps the current question so focus can find its first control; it
         adds no box of its own (`display: contents`). -->
    <div ref="stepEl" class="step">
      <!-- Step 1: what the limit covers ------------------------------------- -->
      <div v-if="step === 'cover'" class="choices">
        <button
          v-for="option in COVERS"
          :key="option"
          type="button"
          class="choice"
          :disabled="!coverHasTarget(option, ownShares)"
          @click="picker.chooseCover(option)"
        >
          <span class="choice-name">{{ COVER_LABEL[option] }}</span>
          <!-- Only a disabled cover says something: why it cannot be picked. -->
          <span v-if="!coverHasTarget(option, ownShares)" class="choice-note">{{ option === 'provider' && ownShares.length ? copy.coverNeedsBuiltin : copy.coverNeedsShare }}</span>
        </button>
      </div>

      <!-- Step 2: the target ------------------------------------------------ -->
      <template v-else-if="step === 'target'">
        <!-- The cover step disables these, but the shares can also empty out
             while this dialog is open. -->
        <EmptyState v-if="!hasTarget" compact :title="copy.pickEmptyTitle">
          <template #action>
            <AppButton size="sm" @click="emit('share')">{{ copy.share }}</AppButton>
          </template>
        </EmptyState>

        <div v-else-if="cover === 'provider'" class="choices">
          <button v-for="provider in targets.providers" :key="provider" type="button" class="choice" @click="picker.chooseProvider(provider)">
            <span class="choice-name">{{ names.provider(provider) }}</span>
          </button>
        </div>

        <div v-else-if="!accountId" class="choices">
          <button
            v-for="{ share, shadowed } in targets.accounts"
            :key="share.accountId"
            type="button"
            class="choice inline"
            @click="picker.chooseAccount(share.accountId)"
          >
            <span class="choice-main">
              <span class="choice-name">
                {{ share.label }}
                <code v-if="share.kind !== 'account'" class="prefix">{{ share.provider }}/*</code>
              </span>
              <span v-if="shadowed" class="choice-note shadowed">{{ copy.usesOwn(memberName, share.provider) }}</span>
            </span>
            <Badge>{{ share.kind === "account" ? names.provider(share.provider) : share.kind === "cli" ? copy.cli : copy.custom }}</Badge>
          </button>
        </div>

        <template v-else>
          <p v-if="modelsLoading" class="note" role="status">{{ copy.modelsLoading }}</p>

          <template v-else-if="catalogModels.length">
            <label class="search">
              <span class="sr-only">{{ copy.searchModels }}</span>
              <TextInput v-model="search" type="search" :placeholder="copy.searchModels" />
            </label>
            <div v-if="matchedModels.length" class="choices scroll">
              <button
                v-for="entry in matchedModels"
                :key="entry.id"
                type="button"
                class="choice"
                :aria-label="copy.addModel(entry.upstream)"
                @click="picker.chooseModel(entry.upstream)"
              >
                <code class="choice-id mono" :title="entry.upstream">{{ entry.upstream }}</code>
              </button>
            </div>
            <p v-else class="note">{{ copy.modelsNoMatch(search.trim()) }}</p>
          </template>

          <!-- Nothing catalogued for this provider: retry first, and only then
               let the operator name the id themselves. The body is only ever
               the load error. -->
          <template v-else>
            <EmptyState compact :title="copy.modelsEmptyTitle" :body="modelsError || undefined">
              <template #action>
                <AppButton size="sm" :loading="modelsLoading" @click="retry">{{ copy.retry }}</AppButton>
              </template>
            </EmptyState>
            <FormField v-if="retried" v-slot="field" :label="copy.modelId" :error="typedError">
              <div class="pair">
                <TextInput :id="field.id" v-model="typedModel" mono :described-by="field.describedBy" @enter="useTypedModel" />
                <AppButton :disabled="!typedModel.trim()" @click="useTypedModel">{{ copy.useModelId }}</AppButton>
              </div>
            </FormField>
          </template>
        </template>
      </template>

      <!-- Step 3: how much -------------------------------------------------- -->
      <template v-else>
        <LimitAmount
          ref="amountRef"
          v-model:kind="kind"
          v-model:interval="interval"
          v-model:ceiling="ceiling"
          :initial="initial"
          :kinds="kinds"
          :draft="draft"
          :sentence="sentence"
          :account-reset="accountReset"
          @commit="commit"
        />
      </template>
    </div>
  </div>
</template>

<style scoped>
.picker {
  display: flex;
  flex-direction: column;
  gap: var(--space-4);
  min-height: 0;
}

.head {
  display: flex;
  align-items: center;
  gap: var(--space-2);
}

/* The step wrapper exists for focus, not for layout: its children stay direct
   flex items of .picker. */
.step {
  display: contents;
}

.head-title {
  margin: 0;
  font-size: var(--text-sm);
  font-weight: var(--weight-semibold);
  letter-spacing: var(--tracking-tight);
}

/* Full-bleed selectable rows: the hover fill runs the whole track, so the list
   reads as one surface rather than a stack of boxes. */
.choices {
  display: flex;
  flex-direction: column;
  min-width: 0;
}

.choices.scroll {
  min-height: 0;
  max-height: min(320px, 40dvh);
  overflow-y: auto;
  overscroll-behavior: contain;
}

.choice {
  display: flex;
  flex-direction: column;
  gap: 2px;
  min-width: 0;
  padding: var(--space-3);
  margin: 0 calc(var(--space-3) * -1);
  border: none;
  border-radius: var(--radius-sm);
  background: transparent;
  text-align: left;
  cursor: pointer;
  transition: background var(--duration-fast) var(--ease);
}

.choice.inline {
  flex-direction: row;
  align-items: center;
  justify-content: space-between;
  gap: var(--space-3);
}

.choice:not(:disabled):hover {
  background: var(--hover);
}

.choice:disabled {
  cursor: not-allowed;
}

.choice:disabled .choice-name {
  color: var(--muted);
}

.choice + .choice {
  box-shadow: inset 0 1px 0 var(--border);
}

.choice-name {
  color: var(--text);
  font-size: var(--text-sm);
  font-weight: var(--weight-medium);
  overflow-wrap: anywhere;
}

.choice-note {
  color: var(--muted);
  font-size: var(--text-sm);
}

.choice-main {
  display: flex;
  flex-direction: column;
  gap: 2px;
  min-width: 0;
}

.prefix {
  margin-left: var(--space-1);
  font-family: var(--mono);
  font-size: var(--text-xs);
  font-weight: var(--weight-normal);
  color: var(--text-secondary);
}

.shadowed {
  color: var(--warn);
}

.choice-id {
  display: block;
  overflow: hidden;
  text-overflow: ellipsis;
  white-space: nowrap;
  color: var(--text);
  font-family: var(--mono);
  font-size: var(--text-xs);
}

.search {
  display: block;
}

/* Input and its neighbour on one row, both on the shared 34px control height. */
.pair {
  display: flex;
  align-items: center;
  gap: var(--space-2);
}

.note {
  margin: 0;
  font-size: var(--text-sm);
  color: var(--muted);
}
</style>
