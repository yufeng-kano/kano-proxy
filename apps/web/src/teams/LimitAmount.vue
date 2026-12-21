<script setup lang="ts">
/**
 * "How much?": the kind, window, ceiling and reset schedule of one limit row
 * (docs/teams.md § Limits, § Editing and resets). The last step of the member
 * limit picker and the whole of a share cap's editor, which is the same row
 * under a `share:` scope, so both phrase and validate a schedule identically.
 *
 * The parent owns the row's kind, window and ceiling (and the draft built from
 * them); this owns the schedule and turns the draft into the row to write.
 */
import { computed, ref, watch } from "vue"
import FormField from "@/components/ui/FormField.vue"
import Segmented from "@/components/ui/Segmented.vue"
import TextInput from "@/components/ui/TextInput.vue"
import { teamCopy as copy } from "../i18n/copy"
import { defaultUtcOffset, inputTimestamp, localInput, nextDefaultReset, offsetLabel, resetDate } from "./time"
import type { LimitInterval, LimitKind, TeamLimitInput } from "./client"

const props = defineProps<{
  initial?: TeamLimitInput
  /** The kinds on offer; a single one is stated rather than offered. */
  kinds: LimitKind[]
  /** The row the parent built from kind, window and ceiling; null while incomplete. */
  draft: TeamLimitInput | null
  /** The whole row read back as one sentence. */
  sentence: string
  /** The reset of the one account the row covers, which its first reset follows; null or absent otherwise. */
  accountReset?: number | null
}>()

const emit = defineEmits<{ commit: [] }>()

const kind = defineModel<LimitKind>("kind", { required: true })
const interval = defineModel<LimitInterval>("interval", { required: true })
const ceiling = defineModel<string>("ceiling", { required: true })

const offset = ref(props.initial?.resetAt != null ? props.initial.utcOffsetMinutes ?? defaultUtcOffset() : defaultUtcOffset())
const storedReset = props.initial?.nextResetAt ?? props.initial?.resetAt ?? null
const firstReset = storedReset ?? nextDefaultReset(interval.value, offset.value, Date.now(), props.accountReset ?? null)
const resetTime = ref(firstReset === null ? "" : localInput(firstReset, offset.value))
const scheduleTouched = ref(false)
/** The reset field still shows a default rather than a stored or typed time. */
const resetIsDefault = ref(storedReset === null)
const offsetOptions = Array.from({ length: 105 }, (_, index) => -720 + index * 15)
/** Another kind is a replacement row: it counts from zero and needs its own future reset. */
const kindChanged = computed(() => !!props.initial && kind.value !== props.initial.kind)
const keepsSchedule = computed(() => !!props.initial && !scheduleTouched.value && !kindChanged.value)
const scheduleValid = computed(() => kind.value === "unlimited" || interval.value === "total" || keepsSchedule.value || (inputTimestamp(resetTime.value, offset.value) ?? 0) > Date.now())
const scheduleMessage = computed(() => {
  if (kindChanged.value) return props.initial?.kind === "unlimited" ? "" : copy.kindChanged
  if (!props.initial || !scheduleTouched.value) return ""
  if (interval.value === "total") return copy.totalChanged
  const timestamp = inputTimestamp(resetTime.value, offset.value)
  return timestamp === null ? copy.invalidReset : copy.scheduleChanged(resetDate(timestamp, offset.value))
})
function showDefaultReset() {
  const next = nextDefaultReset(interval.value, offset.value, Date.now(), props.accountReset ?? null)
  resetTime.value = next === null ? "" : localInput(next, offset.value)
  resetIsDefault.value = true
}
watch(interval, () => {
  scheduleTouched.value = true
  showDefaultReset()
})
/** A shown default keeps its moment in the new zone; a typed time keeps its clock reading, as before. */
function onOffsetChange() {
  scheduleTouched.value = true
  if (resetIsDefault.value) showDefaultReset()
}
// The account's reset is read after the editor opens; it replaces a default nobody has changed yet.
watch(() => props.accountReset, () => {
  if (resetIsDefault.value) showDefaultReset()
})

const kindOptions = computed(() => props.kinds.map(value => ({ value, label: copy.kind[value]! })))
const intervalOptions = (["daily", "weekly", "monthly", "total"] as const).map(value => ({ value, label: copy.interval[value]! }))

/* Segmented speaks `string | number`; these keep the unions intact. */
const kindModel = computed<string | number>({ get: () => kind.value, set: value => { kind.value = value as LimitKind } })
const intervalModel = computed<string | number>({ get: () => interval.value, set: value => { interval.value = value as LimitInterval } })

const unit = computed(() => (kind.value === "usd" ? copy.unitUsd : copy.unitRequests))

const canCommit = computed(() => !!props.draft && scheduleValid.value)

/** The draft with its schedule: what the parent adds to the list it saves. */
function finalize(): TeamLimitInput | null {
  const draft = props.draft
  if (!draft || !scheduleValid.value) return null
  if (draft.kind === "unlimited") return { ...draft, resetAt: null, utcOffsetMinutes: 0, nextResetAt: null }
  const typed = inputTimestamp(resetTime.value, offset.value)
  return {
    ...draft,
    resetAt: interval.value === "total" ? null : keepsSchedule.value ? props.initial?.resetAt ?? null : typed,
    utcOffsetMinutes: keepsSchedule.value ? props.initial?.utcOffsetMinutes ?? 0 : offset.value,
    nextResetAt: interval.value === "total" ? null : keepsSchedule.value ? props.initial?.nextResetAt : typed,
  }
}

defineExpose({ canCommit, finalize })
</script>

<template>
  <div class="amount">
    <div class="pick">
      <span class="pick-label">{{ copy.counts }}</span>
      <Segmented v-if="kindOptions.length > 1" v-model="kindModel" :options="kindOptions" :label="copy.counts" />
      <span v-else class="pick-value">{{ kindOptions[0]?.label }}</span>
    </div>
    <!-- Unlimited counts nothing, so it has no window, ceiling or reset to ask for. -->
    <div v-if="kind !== 'unlimited'" class="pick">
      <span class="pick-label">{{ copy.window }}</span>
      <Segmented v-model="intervalModel" :options="intervalOptions" :label="copy.window" />
    </div>

    <FormField v-if="kind !== 'unlimited'" v-slot="field" :label="copy.ceiling">
      <div class="pair">
        <TextInput :id="field.id" v-model="ceiling" inputmode="numeric" :described-by="field.describedBy" @enter="emit('commit')" />
        <span class="unit">{{ unit }}</span>
      </div>
    </FormField>

    <template v-if="kind !== 'unlimited' && interval !== 'total'">
      <div class="schedule">
        <FormField v-slot="field" :label="copy.timeZone">
          <select :id="field.id" v-model="offset" class="select" @change="onOffsetChange">
            <option v-for="value in offsetOptions" :key="value" :value="value">{{ offsetLabel(value) }}</option>
          </select>
        </FormField>
        <FormField v-slot="field" :label="copy.resetTime" :error="!scheduleValid ? copy.invalidReset : ''">
          <TextInput :id="field.id" v-model="resetTime" type="datetime-local" :described-by="field.describedBy" :invalid="field.invalid" @update:model-value="scheduleTouched = true; resetIsDefault = false" />
        </FormField>
      </div>
    </template>
    <p v-if="scheduleMessage" class="note" role="status">{{ scheduleMessage }}</p>

    <p class="sentence">{{ sentence }}</p>
  </div>
</template>

<style scoped>
.amount {
  display: flex;
  flex-direction: column;
  gap: var(--space-4);
  min-width: 0;
}

.pick {
  display: flex;
  align-items: center;
  justify-content: space-between;
  gap: var(--space-3);
  flex-wrap: wrap;
}

.pick-label {
  font-size: var(--text-xs);
  font-weight: var(--weight-medium);
  color: var(--text-secondary);
}

.pick-value {
  font-size: var(--text-sm);
  color: var(--text);
}

/* Time zone and first reset belong together: side by side where they fit. */
.schedule {
  display: grid;
  grid-template-columns: repeat(auto-fit, minmax(200px, 1fr));
  gap: var(--space-4);
}

/* Input and its unit on one row, both on the shared control height. */
.pair {
  display: flex;
  align-items: center;
  gap: var(--space-2);
}

.unit {
  flex-shrink: 0;
  color: var(--muted);
  font-size: var(--text-sm);
}

.sentence {
  margin: 0;
  padding-top: var(--space-2);
  border-top: 1px solid var(--border);
  font-size: var(--text-sm);
  color: var(--text);
  overflow-wrap: anywhere;
}

.note {
  margin: 0;
  font-size: var(--text-sm);
  color: var(--muted);
}
</style>
