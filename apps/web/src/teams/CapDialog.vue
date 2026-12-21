<script setup lang="ts">
/**
 * The sharer's caps on one share (docs/teams.md § Share caps, HTTP
 * `PUT /api/team/shares/:accountId/caps`): how much everyone else on the team
 * may use it in total. At most one cap per kind, so the editor's kind is fixed
 * by the row it opens on; the window, ceiling and reset fields are the limit
 * editor's own. The body is the full list, edited locally and written once.
 */
import { computed, ref } from "vue"
import AppButton from "@/components/ui/AppButton.vue"
import ActionIcon from "@/components/ui/ActionIcon.vue"
import Banner from "@/components/ui/Banner.vue"
import Modal from "@/components/ui/Modal.vue"
import { teamCopy as copy } from "../i18n/copy"
import LimitAmount from "./LimitAmount.vue"
import { limitDraft } from "./picker"
import { capSentence } from "./shares"
import { amountWords, intervalWords, resetWords, usageWords } from "./summary"
import { resetCap, setCaps, shareReset, type LimitInterval, type TeamLimit, type TeamLimitInput, type TeamShare } from "./client"

type CapKind = "requests" | "usd"

const props = defineProps<{
  capture: () => () => boolean
  share: TeamShare
}>()

const emit = defineEmits<{ close: []; saved: [] }>()

const scope = `share:${props.share.accountId}`
/* A cap starts on its account's reset (docs/teams.md § Web), read when an editor first opens. */
const accountReset = ref<number | null>(null)
let accountResetRead = false
const toInput = (cap: TeamLimit): TeamLimitInput => ({ id: cap.id, revision: cap.revision, scope, kind: cap.kind, interval: cap.interval, ceiling: cap.ceiling, resetAt: cap.resetAt, utcOffsetMinutes: cap.utcOffsetMinutes, nextResetAt: cap.nextResetAt })

const served = ref(new Map(props.share.caps.map(cap => [cap.kind, cap])))
const rows = ref<TeamLimitInput[]>(props.share.caps.map(toInput))
const signature = (list: TeamLimitInput[]) => list.map(row => `${row.kind}|${row.interval}|${row.ceiling}|${row.resetAt ?? ""}|${row.utcOffsetMinutes ?? 0}`).sort().join("\n")
const seedSignature = ref(signature(rows.value))

/** The cap being written: a kind to add, or the kind of a row being edited. */
const editing = ref<{ kind: CapKind; initial?: TeamLimitInput } | null>(null)
const kind = ref<CapKind>("requests")
const interval = ref<LimitInterval>("weekly")
const ceiling = ref("")
const amountRef = ref<InstanceType<typeof LimitAmount> | null>(null)
const draft = computed(() => (editing.value ? limitDraft(scope, kind.value, interval.value, ceiling.value, editing.value.initial) : null))
const readBack = computed(() => copy.capReadBack(draft.value ? amountWords(kind.value, draft.value.ceiling) : kind.value === "usd" ? copy.unitUsd : copy.unitRequests, intervalWords(interval.value)))

const resetting = ref<CapKind | null>(null)
const saving = ref(false)
const error = ref("")

const missingKinds = computed(() => (["requests", "usd"] as const).filter(value => !rows.value.some(row => row.kind === value)))
const dirty = computed(() => signature(rows.value) !== seedSignature.value || !!editing.value)
/** With the editor open, Save takes its row too, so the row must be complete. */
const canSave = computed(() => dirty.value && (!editing.value || !!amountRef.value?.canCommit))

function startEdit(target: CapKind, initial?: TeamLimitInput) {
  resetting.value = null
  editing.value = { kind: target, initial }
  kind.value = target
  // A fresh cap starts per week, like a fresh limit; an edit starts from the row.
  interval.value = initial?.interval ?? "weekly"
  ceiling.value = initial ? String(initial.ceiling) : ""
  if (!accountResetRead) {
    accountResetRead = true
    const fresh = props.capture()
    void shareReset(props.share).then(at => { if (fresh()) accountReset.value = at })
  }
}

function removeRow(target: CapKind) {
  if (resetting.value === target) resetting.value = null
  if (editing.value?.kind === target) editing.value = null
  rows.value = rows.value.filter(row => row.kind !== target)
}

/** The rows the PUT writes: the list, with the open editor's row in its kind's place. */
function pending(): TeamLimitInput[] | null {
  if (!editing.value) return rows.value
  const row = amountRef.value?.finalize()
  if (!row) return null
  return [...rows.value.filter(other => other.kind !== row.kind), row]
}

async function write(list: TeamLimitInput[]) {
  const result = await setCaps(
    props.share.accountId,
    list.map(({ scope: _scope, ...row }) => row),
    [...served.value.values()].map(cap => ({ id: cap.id, revision: cap.revision })),
  )
  return result.caps
}

function adopt(caps: TeamLimit[]) {
  served.value = new Map(caps.map(cap => [cap.kind, cap]))
  rows.value = caps.map(toInput)
  seedSignature.value = signature(rows.value)
  editing.value = null
}

async function submit() {
  if (saving.value || !canSave.value) return
  const list = pending()
  if (!list) return
  const fresh = props.capture()
  saving.value = true
  error.value = ""
  try {
    await write(list)
    if (!fresh()) return
    emit("saved")
    emit("close")
  } catch (e) {
    if (fresh()) error.value = e instanceof Error ? e.message : copy.capsSaveFailed
  } finally {
    if (fresh()) saving.value = false
  }
}

/** A reset reads the stored revision, so pending edits are written first (the confirmation says so). */
async function resetUsage() {
  const target = resetting.value
  if (!target || saving.value || !served.value.has(target)) return
  const list = pending()
  if (!list) return
  const fresh = props.capture()
  saving.value = true
  error.value = ""
  try {
    if (dirty.value) {
      const caps = await write(list)
      if (!fresh()) return
      adopt(caps)
      emit("saved")
    }
    const cap = served.value.get(target)
    if (!cap) { resetting.value = null; return }
    const result = await resetCap(props.share.accountId, cap)
    if (!fresh()) return
    served.value.set(target, result.cap)
    rows.value = rows.value.map(row => (row.kind === target ? toInput(result.cap) : row))
    seedSignature.value = signature(rows.value)
    resetting.value = null
    emit("saved")
  } catch (e) {
    if (fresh()) error.value = e instanceof Error ? e.message : copy.resetFailed
  } finally {
    if (fresh()) saving.value = false
  }
}

/** Used / ceiling is a fact about a stored cap; an edited ceiling reads against the server's usage. */
function usage(row: TeamLimitInput): string {
  const cap = served.value.get(row.kind as CapKind)
  return cap ? usageWords({ ...cap, ceiling: row.ceiling }) : copy.pendingUsage
}
</script>

<template>
  <Modal :title="copy.capTitle(share.label)" size="md" @close="!saving && emit('close')">
    <div class="body">
      <ul v-if="rows.length" class="caps" :aria-label="copy.capsLabel(share.label)">
        <li v-for="row in rows" :key="row.kind" class="cap">
          <div class="cap-main">
            <p class="cap-words">{{ capSentence(row) }}</p>
            <p class="cap-meta">{{ usage(row) }}</p>
            <p v-if="served.get(row.kind as CapKind) && resetWords(served.get(row.kind as CapKind)!)" class="cap-meta">{{ resetWords(served.get(row.kind as CapKind)!) }}</p>
          </div>
          <div class="cap-actions">
            <AppButton size="sm" variant="ghost" :disabled="saving" @click="startEdit(row.kind as CapKind, row)">{{ copy.edit }}</AppButton>
            <AppButton v-if="served.has(row.kind as CapKind)" size="sm" variant="ghost" :disabled="saving" @click="resetting = row.kind as CapKind">{{ copy.resetLimit }}</AppButton>
            <AppButton size="sm" variant="ghost" icon-only :label="copy.removeCap(capSentence(row))" :disabled="saving" @click="removeRow(row.kind as CapKind)">
              <template #icon><ActionIcon name="close" /></template>
            </AppButton>
          </div>
        </li>
      </ul>
      <p v-else-if="!editing" class="note">{{ copy.capsEmpty }}</p>

      <div v-if="resetting" class="box">
        <p class="cap-words">{{ capSentence(rows.find(row => row.kind === resetting)!) }}</p>
        <p class="note">{{ dirty ? copy.resetSavesFirst : copy.resetConfirm }}</p>
        <div class="cap-actions end">
          <AppButton size="sm" :disabled="saving" @click="resetting = null">{{ copy.cancel }}</AppButton>
          <AppButton size="sm" variant="primary" :loading="saving" @click="resetUsage">{{ dirty ? copy.saveAndReset : copy.resetNow }}</AppButton>
        </div>
      </div>

      <section v-if="editing" class="box">
        <div class="box-head">
          <h3 class="box-title">{{ editing.initial ? copy.editLimit : copy.newCap }}</h3>
          <AppButton size="sm" variant="ghost" icon-only :label="copy.discardCap" :disabled="saving" @click="editing = null">
            <template #icon><ActionIcon name="close" /></template>
          </AppButton>
        </div>
        <LimitAmount
          :key="editing.kind + (editing.initial ? ':edit' : ':new')"
          ref="amountRef"
          v-model:kind="kind"
          v-model:interval="interval"
          v-model:ceiling="ceiling"
          :initial="editing.initial"
          :kinds="[editing.kind]"
          :draft="draft"
          :sentence="readBack"
          :account-reset="accountReset"
          @commit="submit"
        />
      </section>

      <div v-else-if="missingKinds.length" class="add">
        <AppButton v-for="value in missingKinds" :key="value" size="sm" :disabled="saving" @click="startEdit(value)">
          <template #icon><ActionIcon name="plus" /></template>
          {{ copy.addCap[value] }}
        </AppButton>
      </div>

      <Banner v-if="error" tone="error">{{ error }}</Banner>
    </div>

    <template #footer>
      <AppButton variant="ghost" :disabled="saving" @click="emit('close')">{{ copy.cancel }}</AppButton>
      <AppButton variant="primary" :disabled="!canSave" :loading="saving" @click="submit">{{ copy.saveChanges }}</AppButton>
    </template>
  </Modal>
</template>

<style scoped>
.body {
  display: flex;
  flex-direction: column;
  gap: var(--space-4);
  min-height: 0;
}

.note {
  margin: 0;
  font-size: var(--text-sm);
  color: var(--muted);
  line-height: 1.6;
}

.caps {
  margin: 0;
  padding: 0;
  list-style: none;
}

.cap {
  display: flex;
  align-items: center;
  gap: var(--space-3);
  padding: var(--space-2) 0;
}

.cap + .cap {
  border-top: 1px solid var(--border);
}

.cap-main {
  flex: 1;
  min-width: 0;
}

.cap-words {
  margin: 0;
  font-size: var(--text-sm);
  color: var(--text);
}

.cap-meta {
  margin: 2px 0 0;
  font-size: var(--text-sm);
  color: var(--muted);
  font-variant-numeric: tabular-nums;
}

.cap-actions {
  display: flex;
  align-items: center;
  flex-wrap: wrap;
  gap: var(--space-1);
}

.cap-actions.end {
  justify-content: flex-end;
}

.box {
  display: flex;
  flex-direction: column;
  gap: var(--space-3);
  padding: var(--space-4);
  border: 1px solid var(--border);
  border-radius: var(--radius-sm);
}

.box-head {
  display: flex;
  align-items: center;
  justify-content: space-between;
}

.box-title {
  margin: 0;
  font-size: var(--text-sm);
  font-weight: var(--weight-semibold);
}

.add {
  display: flex;
  flex-wrap: wrap;
  gap: var(--space-2);
}

@media (max-width: 640px) {
  .cap {
    flex-wrap: wrap;
  }

  .cap-main {
    flex-basis: 100%;
  }
}
</style>
