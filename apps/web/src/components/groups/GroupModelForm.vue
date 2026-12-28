<script setup lang="ts">
/** One model of a group: its name, then its targets in the order they are tried. */
import { nextTick, ref } from "vue"
import ActionIcon from "@/components/ui/ActionIcon.vue"
import AppButton from "@/components/ui/AppButton.vue"
import FormField from "@/components/ui/FormField.vue"
import TextInput from "@/components/ui/TextInput.vue"
import type { TargetAccounts } from "@/composables/useTargetAccounts"
import { useI18n } from "@/i18n"
import { asBuiltin, identityOf, prefixOf, type ModelRow } from "@/services/groupTargets"
import type { ModelGroupTarget } from "@/types"

const props = defineProps<{
  /** The dialog's working copy, edited in place. */
  model: ModelRow
  accounts: TargetAccounts
  nameError: string | null
  /** A save was refused, so an empty target list now reads as an error. */
  showMissingTargets: boolean
}>()
const emit = defineEmits<{
  remove: []
  pick: []
  error: [string | null]
  /** The control that had focus is gone or disabled. */
  focusLost: []
}>()

const { t } = useI18n()

/** The move buttons' only feedback for a screen-reader user. */
const announcement = ref("")

/**
 * The accounts a target can be moved to, with the pool first for a builtin. An
 * account another row of this model already uses is disabled, since the pair
 * would be a duplicate. The current pin is always listed, so a select never
 * silently drops it.
 */
function accountChoices(target: ModelGroupTarget) {
  const key = prefixOf(target.model)
  const options = props.accounts.accountsFor(key).map((a) => ({ value: a.pin ? a.id : "", label: a.label }))
  if (asBuiltin(key)) options.unshift({ value: "", label: t("groups.account.any") })
  if (target.account_id && !options.some((o) => o.value === target.account_id)) {
    options.push({
      value: target.account_id,
      label: target.account_label ?? t("groups.account.missing"),
    })
  }
  return options.map((o) => ({
    ...o,
    disabled: props.model.targets.some(
      (other) =>
        other !== target &&
        identityOf(other) === identityOf({ model: target.model, account_id: o.value || null }),
    ),
  }))
}

/** Moves a target to another account in place: its position in the order is worth keeping. */
function setAccount(target: ModelGroupTarget, accountId: string) {
  target.account_id = accountId || null
  target.account_label =
    props.accounts.accountsFor(prefixOf(target.model)).find((a) => a.id === accountId)?.label ?? null
}

/** What a target of a one-key provider says in place of the account select. */
function accountText(target: ModelGroupTarget): string {
  return (
    props.accounts.pinnedLabel(target) ??
    props.accounts.accountsFor(prefixOf(target.model))[0]?.label ??
    t("groups.account.any")
  )
}

function removeTarget(index: number) {
  props.model.targets.splice(index, 1)
  emit("error", null)
  announcement.value = ""
  emit("focusLost")
}

async function move(from: number, to: number, event: Event) {
  const button = event.currentTarget as HTMLButtonElement
  const [moved] = props.model.targets.splice(from, 1)
  if (!moved) return
  props.model.targets.splice(to, 0, moved)
  announcement.value = t("groups.dialog.moved", {
    target: moved.model,
    position: to + 1,
    total: props.model.targets.length,
  })
  // Moving the row's element drops focus, and at either end the button is now disabled.
  await nextTick()
  if (button.disabled) emit("focusLost")
  else button.focus()
}
</script>

<template>
  <div>
    <div class="name-row">
      <FormField
        v-slot="field"
        :label="t('groups.dialog.modelField')"
        :error="nameError ?? undefined"
      >
        <TextInput
          :id="field.id"
          v-model="model.name"
          mono
          autocapitalize="off"
          spellcheck="false"
          :placeholder="t('groups.dialog.modelPlaceholder')"
          :described-by="field.describedBy"
          :invalid="field.invalid"
        />
      </FormField>
      <AppButton
        variant="ghost"
        :label="t('groups.dialog.removeModelNamed', { name: model.name })"
        @click="emit('remove')"
      >
        {{ t("groups.dialog.removeModel") }}
      </AppButton>
    </div>

    <div class="targets">
      <h4 class="targets-title">{{ t("groups.dialog.targetsLabel") }}</h4>
      <!-- The position is the routing rule, so it is real text in the
           row rather than a list marker: `list-style: none` drops list
           semantics in Safari, and the number must survive. -->
      <ol v-if="model.targets.length" class="rows">
        <li v-for="(target, index) in model.targets" :key="target.uid" class="target">
          <span class="pos tabular">{{ index + 1 }}</span>
          <code class="mono target-id">{{ target.model }}</code>
          <div class="target-account">
            <select
              v-if="asBuiltin(prefixOf(target.model)) || accounts.isMissingAccount(target)"
              class="select account"
              :class="{ missing: accounts.isMissingAccount(target) }"
              :aria-label="t('groups.dialog.accountLabel', { target: target.model })"
              :value="target.account_id ?? ''"
              @change="setAccount(target, ($event.target as HTMLSelectElement).value)"
            >
              <option
                v-for="option in accountChoices(target)"
                :key="option.value"
                :value="option.value"
                :disabled="option.disabled"
              >
                {{ option.label }}
              </option>
            </select>
            <span v-else class="account-text">{{ accountText(target) }}</span>
            <span v-if="accounts.isMissingAccount(target)" class="target-warning">
              {{ t("groups.account.skipped") }}
            </span>
          </div>
          <div class="target-actions">
            <template v-if="model.targets.length > 1">
              <AppButton
                icon-only
                size="sm"
                variant="ghost"
                :label="t('groups.dialog.moveUp', { target: target.model })"
                :disabled="index === 0"
                @click="move(index, index - 1, $event)"
              >
                <template #icon><ActionIcon name="arrow-up" /></template>
              </AppButton>
              <AppButton
                icon-only
                size="sm"
                variant="ghost"
                :label="t('groups.dialog.moveDown', { target: target.model })"
                :disabled="index === model.targets.length - 1"
                @click="move(index, index + 1, $event)"
              >
                <template #icon><ActionIcon name="arrow-down" /></template>
              </AppButton>
            </template>
            <AppButton
              icon-only
              size="sm"
              variant="ghost"
              :label="t('groups.dialog.removeTarget', { target: target.model })"
              @click="removeTarget(index)"
            >
              <template #icon><ActionIcon name="close" /></template>
            </AppButton>
          </div>
        </li>
      </ol>
      <p v-if="showMissingTargets && !model.targets.length" class="targets-error" role="alert">
        {{ t("groups.error.modelNeedsTargets") }}
      </p>
      <AppButton class="add-target" @click="emit('pick')">
        <template #icon><ActionIcon name="plus" /></template>
        {{ t("groups.dialog.addTarget") }}
      </AppButton>
    </div>

    <!-- Outside the list above so it survives its rerender. -->
    <span class="sr-only" role="status" aria-live="polite">{{ announcement }}</span>
  </div>
</template>

<style scoped>
.name-row {
  display: grid;
  grid-template-columns: minmax(0, 1fr) auto;
  gap: var(--space-2);
}

/* Level with the input, whether or not an error sits under it. */
.name-row > :deep(.btn) {
  margin-top: calc(var(--text-xs) * 1.5 + var(--space-2));
}

.targets {
  display: grid;
  grid-template-columns: minmax(0, 1fr);
  justify-items: start;
  gap: var(--space-2);
}

.targets-title {
  margin: 0;
  color: var(--text-secondary);
  font-size: var(--text-xs);
  font-weight: var(--weight-medium);
}

.rows {
  width: 100%;
  margin: 0;
  padding: 0;
  list-style: none;
}

.target {
  display: grid;
  grid-template-columns: 20px minmax(0, 1fr) auto;
  grid-template-areas:
    "pos id actions"
    ". account actions";
  gap: var(--space-1) var(--space-2);
  padding: var(--space-3) 0;
  border-top: 1px solid var(--border);
}

.target:last-child {
  border-bottom: 1px solid var(--border);
}

.pos {
  grid-area: pos;
  color: var(--muted);
  font-size: var(--text-xs);
  line-height: 20px;
}

.target-account {
  display: grid;
  grid-area: account;
  grid-template-columns: minmax(0, 1fr);
  justify-items: start;
  gap: var(--space-1);
  min-width: 0;
}

/* Wraps rather than truncating: which model it is, is what the row is read for. */
.target-id {
  grid-area: id;
  color: var(--text);
  font-size: var(--text-xs);
  line-height: 20px;
  overflow-wrap: anywhere;
}

/* A line of text until it is hovered or focused; the chevron says it opens. */
.select.account {
  width: auto;
  max-width: 100%;
  height: 28px;
  margin-left: calc(var(--space-2) * -1);
  padding: 0 28px 0 var(--space-2);
  border-color: transparent;
  background-color: transparent;
  background-position: right 8px center;
  color: var(--text-secondary);
  font-size: var(--text-xs);
}

.select.account:hover {
  background-color: var(--hover);
}

.select.account.missing {
  margin-left: 0;
  border-color: var(--warn-border);
  color: var(--warn);
}

.account-text {
  color: var(--text-secondary);
  font-size: var(--text-xs);
  line-height: 28px;
}

.target-warning {
  color: var(--warn);
  font-size: var(--text-xs);
}

.target-actions {
  grid-area: actions;
  display: flex;
  align-items: flex-start;
}

.targets-error {
  margin: 0;
  color: var(--danger);
  font-size: var(--text-xs);
}

.add-target {
  margin-top: var(--space-1);
}

@media (max-width: 640px) {
  /* The id takes the row's full width; its controls sit level with the account. */
  .target {
    grid-template-areas:
      "pos id id"
      ". account actions";
  }
}

/* Touch targets, and 16px selects so iOS Safari does not zoom the sheet. */
@media (pointer: coarse) {
  .select.account {
    height: 40px;
    font-size: var(--text-md);
  }

  .account-text {
    font-size: var(--text-sm);
    line-height: 40px;
  }

  .target-id {
    font-size: var(--text-sm);
  }

  .target-actions :deep(.btn) {
    width: 40px;
    min-height: 40px;
  }
}
</style>
