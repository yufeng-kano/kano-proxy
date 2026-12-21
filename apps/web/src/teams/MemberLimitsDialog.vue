<script setup lang="ts">
/**
 * One member's limits in the viewer's own pool (docs/teams.md HTTP PUT
 * /api/team/members/:userId/limits): any sharer edits theirs, never another
 * sharer's rows.
 *
 * The body is the full list, so the dialog edits a local copy and writes it
 * once. Adding a row replaces the list with the stepped picker rather than
 * opening a second dialog on top of this one.
 */
import { computed, nextTick, ref } from "vue"
import AppButton from "@/components/ui/AppButton.vue"
import ActionIcon from "@/components/ui/ActionIcon.vue"
import Banner from "@/components/ui/Banner.vue"
import Modal from "@/components/ui/Modal.vue"
import { teamCopy as copy } from "../i18n/copy"
import LimitPicker from "./LimitPicker.vue"
import { limitSentence, usageWords, resetWords, scopeWords, type ScopeNames } from "./summary"
import { listCatalogModels, saveMemberLimits, resetMemberLimit, type CatalogEntry, type TeamLimit, type TeamLimitInput, type TeamMember, type TeamShare } from "./client"

const props = defineProps<{
  capture: () => () => boolean
  member: TeamMember
  /** The pool's sharer: the signed-in viewer. */
  viewerId: string
  shares: TeamShare[]
  names: ScopeNames
}>()

const emit = defineEmits<{ close: []; saved: []; share: [] }>()

const toInput = (limit: TeamLimit): TeamLimitInput => ({ id: limit.id, revision: limit.revision, scope: limit.scope, kind: limit.kind, interval: limit.interval, ceiling: limit.ceiling, resetAt: limit.resetAt, utcOffsetMinutes: limit.utcOffsetMinutes, nextResetAt: limit.nextResetAt })

const seed = props.member.limits.map(toInput)
const rows = ref<TeamLimitInput[]>(seed.map(row => ({ ...row })))
/** The server's window computation, keyed the way a row is identified. */
const served = ref(new Map(props.member.limits.map(limit => [`${limit.scope}|${limit.kind}`, limit])))

const pickerRef = ref<InstanceType<typeof LimitPicker> | null>(null)
const picking = ref(false)
const editing = ref<TeamLimitInput | undefined>()
const resetting = ref<TeamLimitInput | null>(null)
const saving = ref(false)
const error = ref("")

const models = ref<CatalogEntry[]>([])
const modelsLoading = ref(false)
const modelsError = ref("")
let modelsLoaded = false

const listEl = ref<HTMLElement | null>(null)
const addButton = ref<InstanceType<typeof AppButton> | null>(null)

/** A set keyed by (scope, kind): the list is unordered, the server keys it so too. */
const signature = (list: TeamLimitInput[]) => list.map(row => `${row.scope}|${row.kind}|${row.interval}|${row.ceiling}|${row.resetAt ?? ""}|${row.utcOffsetMinutes ?? 0}`).sort().join("\n")
const seedSignature = ref(signature(seed))
const dirty = computed(() => signature(rows.value) !== seedSignature.value)

/** Every edit unmounts the control that made it, so focus is placed by hand. */
function focusAdd() {
  addButton.value?.$el?.focus?.()
}

/** Remaining is a fact about a row the server already holds, not a new one. */
function usage(row: TeamLimitInput): string {
  if (row.kind === "unlimited") return usageWords({ kind: row.kind, used: 0, ceiling: 0 })
  const limit = served.value.get(`${row.scope}|${row.kind}`)
  return limit ? usageWords({ ...limit, ceiling: row.ceiling }) : copy.pendingUsage
}
function edit(row?: TeamLimitInput) { editing.value = row; picking.value = true; resetting.value = null }
/** An edit may move the row to any kind its scope has free, never onto another row. */
const takenKinds = computed(() => {
  const row = editing.value
  return row ? rows.value.filter(other => other !== row && other.scope === row.scope).map(other => other.kind) : []
})
/** What the server now holds becomes the list, so nothing is left to save. */
function adopt(limits: TeamLimit[]) {
  served.value = new Map(limits.map(limit => [`${limit.scope}|${limit.kind}`, limit]))
  rows.value = limits.map(toInput)
  seedSignature.value = signature(rows.value)
}
/** A reset reads the stored revision, so pending edits are written first (the confirmation says so). */
async function resetUsage() {
  const row = resetting.value
  if (!row || saving.value || !served.value.has(`${row.scope}|${row.kind}`)) return
  const key = `${row.scope}|${row.kind}`
  const fresh = props.capture()
  saving.value = true; error.value = ""
  try {
    if (dirty.value) {
      const result = await saveMemberLimits(props.member.userId, rows.value, [...served.value.values()].map(old => ({ id: old.id, revision: old.revision })))
      if (!fresh()) return
      adopt(result.limits)
      emit("saved")
    }
    const limit = served.value.get(key)
    if (!limit) { resetting.value = null; return }
    const result = await resetMemberLimit(props.member.userId, limit)
    if (!fresh()) return
    served.value.set(`${limit.scope}|${limit.kind}`, result.limit)
    rows.value = rows.value.map(r => r.id === result.limit.id ? toInput(result.limit) : r)
    seedSignature.value = signature(rows.value)
    resetting.value = null
    emit("saved")
  } catch (e) {
    if (fresh()) error.value = e instanceof Error ? e.message : copy.resetFailed
  } finally { if (fresh()) saving.value = false }
}

/** `force` is the operator pressing Retry; the picker's own entry is not. */
async function loadModels(force = false) {
  if (modelsLoading.value || (modelsLoaded && !force)) return
  const fresh = props.capture()
  modelsLoading.value = true
  modelsError.value = ""
  try {
    const entries = await listCatalogModels()
    if (!fresh()) return
    models.value = entries
    modelsLoaded = true
  } catch (e) {
    if (fresh()) modelsError.value = e instanceof Error ? e.message : ""
  } finally {
    if (fresh()) modelsLoading.value = false
  }
}

/** One row per (scope, kind) — the server's own uniqueness, enforced here too. */
function add(limit: TeamLimitInput) {
  // An edit that changed the kind replaces the row it started from.
  const from = editing.value ? rows.value.indexOf(editing.value) : -1
  if (from >= 0) rows.value.splice(from, 1)
  const at = rows.value.findIndex(row => row.scope === limit.scope && row.kind === limit.kind)
  if (at >= 0) rows.value.splice(at, 1, limit)
  else rows.value.splice(from >= 0 ? from : rows.value.length, 0, limit)
  void closePicker()
}

async function closePicker() {
  picking.value = false
  await nextTick()
  focusAdd()
}

async function removeAt(index: number) {
  if (rows.value[index] === resetting.value) resetting.value = null
  rows.value.splice(index, 1)
  await nextTick()
  // The removed row's place is now the next row's; the last row leaves none.
  const buttons = [...(listEl.value?.querySelectorAll<HTMLElement>("button") ?? [])]
  const next = buttons[Math.min(index, buttons.length - 1)]
  if (next) next.focus()
  else focusAdd()
}

async function submit() {
  if (saving.value || !dirty.value) return
  const fresh = props.capture()
  saving.value = true
  error.value = ""
  try {
    await saveMemberLimits(props.member.userId, rows.value, [...served.value.values()].map(row => ({ id: row.id, revision: row.revision })))
    if (!fresh()) return
    emit("saved")
    emit("close")
  } catch (e) {
    if (fresh()) error.value = e instanceof Error ? e.message : copy.limitsSaveFailed
  } finally {
    if (fresh()) saving.value = false
  }
}
</script>

<template>
  <Modal :title="copy.limitsFor(member.name || member.email)" size="md" @close="!saving && emit('close')">
    <div class="body">
      <LimitPicker
        v-if="picking"
        ref="pickerRef"
        :initial="editing"
        :taken-kinds="takenKinds"
        :member="member"
        :viewer-id="viewerId"
        :shares="shares"
        :names="names"
        :models="models"
        :models-loading="modelsLoading"
        :models-error="modelsError"
        :capture="capture"
        @add="add"
        @cancel="closePicker"
        @share="emit('share')"
        @load-models="loadModels"
      />

      <template v-else>
        <ul v-if="rows.length" ref="listEl" class="limits">
          <li v-for="(row, index) in rows" :key="`${row.scope}|${row.kind}`" class="limit">
            <div class="limit-main">
              <p class="limit-words">{{ limitSentence(row, names) }}</p>
              <p class="limit-left">{{ usage(row) }}</p>
              <p v-if="resetWords(row)" class="limit-left">{{ resetWords(row) }}</p>
            </div>
            <div class="limit-actions">
            <AppButton size="sm" variant="ghost" :disabled="saving" @click="edit(row)">{{ copy.edit }}</AppButton>
            <!-- Only usage the server already counts can be reset: not an unlimited row, not a row this dialog just made. -->
            <AppButton v-if="row.kind !== 'unlimited' && served.has(`${row.scope}|${row.kind}`)" size="sm" variant="ghost" :disabled="saving" @click="resetting = row">{{ copy.resetLimit }}</AppButton>
            <AppButton
              size="sm"
              variant="ghost"
              icon-only
              :label="copy.removeLimit(scopeWords(row.scope, names))"
              :disabled="saving"
              @click="removeAt(index)"
            >
              <template #icon><ActionIcon name="close" /></template>
            </AppButton>
            </div>
          </li>
        </ul>
        <p v-else class="note">{{ copy.limitsEmpty }}</p>

        <div v-if="resetting" class="reset-confirm">
          <p class="limit-words">{{ limitSentence(resetting, names) }}</p>
          <p class="note">{{ dirty ? copy.resetSavesFirst : copy.resetConfirm }}</p>
          <div class="limit-actions">
            <AppButton size="sm" :disabled="saving" @click="resetting = null">{{ copy.cancel }}</AppButton>
            <AppButton size="sm" variant="primary" :loading="saving" @click="resetUsage">{{ dirty ? copy.saveAndReset : copy.resetNow }}</AppButton>
          </div>
        </div>
        <div class="add">
          <AppButton ref="addButton" size="sm" :disabled="saving" @click="edit()">
            <template #icon><ActionIcon name="plus" /></template>
            {{ copy.addLimit }}
          </AppButton>
        </div>

        <Banner v-if="error" tone="error">{{ error }}</Banner>
      </template>
    </div>

    <template #footer>
      <AppButton variant="ghost" :disabled="saving" @click="emit('close')">{{ copy.cancel }}</AppButton>
      <AppButton v-if="picking" variant="primary" :disabled="!pickerRef?.canCommit" @click="pickerRef?.commit()">{{ editing ? copy.applyEdit : copy.addLimit }}</AppButton>
      <AppButton v-else variant="primary" :disabled="!dirty" :loading="saving" @click="submit">{{ copy.saveChanges }}</AppButton>
    </template>
  </Modal>
</template>

<style scoped>
.limit-actions { display: flex; align-items: center; flex-wrap: wrap; gap: var(--space-1); }
.reset-confirm { display: flex; flex-direction: column; gap: var(--space-3); padding: var(--space-3); border: 1px solid var(--border); border-radius: var(--radius-sm); }
.body {
  display: flex;
  flex-direction: column;
  gap: var(--space-4);
  min-height: 0;
}

.limits {
  display: flex;
  flex-direction: column;
  margin: 0;
  padding: 0;
  list-style: none;
  min-height: 0;
  max-height: min(360px, 44dvh);
  overflow-y: auto;
  overscroll-behavior: contain;
}

.limit {
  display: flex;
  align-items: center;
  gap: var(--space-3);
  padding: var(--space-3) 0;
}

.limit + .limit {
  border-top: 1px solid var(--border);
}

.limit-main {
  flex: 1;
  min-width: 0;
}

.limit-words {
  margin: 0;
  font-size: var(--text-sm);
  color: var(--text);
  overflow-wrap: anywhere;
}

.limit-left {
  margin: 2px 0 0;
  font-size: var(--text-sm);
  color: var(--muted);
}

.add {
  display: flex;
}

.note {
  margin: 0;
  font-size: var(--text-sm);
  color: var(--muted);
  line-height: 1.6;
}
@media (max-width: 640px) { .limit { flex-wrap: wrap; } .limit-main { flex-basis: 100%; } }
</style>
