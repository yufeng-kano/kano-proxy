<script setup lang="ts">
/**
 * Create / edit a model group — a virtual endpoint: a `/g/<slug>/…`
 * base URL plus the models callable on it, each with its own ordered target
 * list (docs/admin-ui.md § Groups page).
 *
 * A list and a pane. The list names what the group holds: General, then its
 * models. The pane edits the one that is open, and **Add target** swaps the
 * pane to the picker, one searchable list over every provider. Below 768px
 * the list and the pane take turns, so each step has the whole sheet.
 *
 * Duplicate identity is model + account within one group model, exactly as
 * the server checks it.
 *
 * Delete lives in the footer, same reasoning as key revoke: rare and
 * irreversible, so it costs opening the group first and confirming.
 */
import { computed, nextTick, onMounted, ref, watch } from "vue"
import { useConfirm } from "@/composables/useConfirm"
import { useTargetAccounts } from "@/composables/useTargetAccounts"
import { useI18n } from "@/i18n"
import {
  ApiError,
  createModelGroup,
  deleteModelGroup,
  updateModelGroup,
} from "@/services/api"
import {
  DEFAULT_ROUTING_STRATEGY,
  MODEL_GROUP_MODEL_NAME_MAX,
  MODEL_GROUP_MODELS_MAX,
  MODEL_GROUP_NAME_MAX,
  MODEL_GROUP_SLUG_RE,
  type CatalogModel,
  type LaunchSettings,
  type ModelGroup,
  type RoutingStrategy,
} from "@/types"
import GroupGeneralForm from "./groups/GroupGeneralForm.vue"
import GroupModelForm from "./groups/GroupModelForm.vue"
import GroupPaneHead from "./groups/GroupPaneHead.vue"
import GroupSectionList from "./groups/GroupSectionList.vue"
import GroupTargetPicker from "./groups/GroupTargetPicker.vue"
import AppButton from "./ui/AppButton.vue"
import Banner from "./ui/Banner.vue"
import Modal from "./ui/Modal.vue"
import { useBackLayer } from "@/services/backLayers"
import { prefixOf, toModelRow, type ModelRow } from "@/services/groupTargets"

const props = defineProps<{
  /** null/omitted = create mode. A group = edit mode, prefilled from it. */
  group?: ModelGroup | null
  /** The catalog the page already holds — the picker's source, filtered client-side. */
  catalog: CatalogModel[]
}>()

const emit = defineEmits<{ close: []; saved: [] }>()

const { t } = useI18n()
const confirm = useConfirm()
const accounts = useTargetAccounts()

const isEdit = computed(() => !!props.group)

/** The display label — free text, and never part of the URL. */
const name = ref(props.group?.name ?? "")
/** The endpoint's URL id. Working copies: everything is only sent on Save. */
const slug = ref(props.group?.slug ?? "")
/** The group's models, each with its ordered targets. */
const models = ref<ModelRow[]>((props.group?.models ?? []).map(toModelRow))
/** What the pane edits: the group's own fields, or one model by uid. */
const selected = ref<"general" | number>(models.value[0]?.uid ?? "general")
/** Below 768px only: the pane is showing in place of the list. */
const paneOpen = ref(false)
/** The pane shows the picker for the selected model instead of its targets. */
const picking = ref(false)
const list = ref<InstanceType<typeof GroupSectionList> | null>(null)
const paneEl = ref<HTMLElement | null>(null)
/**
 * How the group orders its targets, sent back unchanged: `ordered` is the only
 * strategy, so the dialog offers no choice. A new group starts on the default.
 */
const strategy: RoutingStrategy = props.group?.strategy ?? DEFAULT_ROUTING_STRATEGY
/** The group's MCP account: "" for none (a select's value), else an own Claude Code account id. */
const mcpAccountId = ref<string>(props.group?.mcp_account_id ?? "")
/** What the CLI's launches do without flags; a new group starts on the server's defaults. */
const launch = ref<LaunchSettings>({
  ...(props.group?.launch ?? { chrome: true, remote_control: true, separate_model: false }),
})
/** The settings changed here: the CLI edits them too, so an untouched one is not sent back. */
function launchChanges(): Partial<LaunchSettings> {
  const stored = props.group?.launch
  return Object.fromEntries(
    Object.entries(launch.value).filter(
      ([name, on]) => stored?.[name as keyof LaunchSettings] !== on,
    ),
  )
}
/** Only the group the CLI launches Claude Code on reads them. */
const showLaunch = computed(() => slug.value.trim() === "claude-code")

/** The picker's filters, kept for the next model it opens on. */
const providerFilter = ref("")
const accountFilter = ref("")

const saving = ref(false)
const deleting = ref(false)
const nameError = ref<string | null>(null)
const slugError = ref<string | null>(null)
/** A save was refused, so an empty name or target list now reads as an error. */
const attempted = ref(false)
const error = ref<string | null>(null)

onMounted(() => {
  // The MCP select lists the viewer's Claude Code accounts.
  accounts.ensureAccounts("claude-code")
  // A pin that no longer resolves is flagged in the list, before its model is opened.
  for (const model of models.value) {
    for (const target of model.targets) {
      if (target.account_id) accounts.ensureAccounts(prefixOf(target.model))
    }
  }
})

/* --- Group models --------------------------------------------------------- */

const selectedModel = computed<ModelRow | null>(
  () => models.value.find((m) => m.uid === selected.value) ?? null,
)

/** Each row of the open model offers its provider's accounts. */
watch(
  () => selectedModel.value?.targets.map((target) => prefixOf(target.model)) ?? [],
  (keys) => keys.forEach(accounts.ensureAccounts),
  { immediate: true },
)

const paneTitle = computed(() => {
  if (picking.value) return t("groups.dialog.pickerLabel")
  if (!selectedModel.value) return t("groups.dialog.generalLabel")
  return selectedModel.value.name.trim() || t("groups.dialog.newModel")
})

/**
 * Keeps focus inside the dialog when the control that had it is gone: Modal
 * hears Escape and Tab only from there.
 */
async function focusPane() {
  await nextTick()
  paneEl.value?.focus()
}

/** Opens General or a model in the pane. */
function show(target: "general" | number) {
  selected.value = target
  picking.value = false
  paneOpen.value = true
  if (paneEl.value) paneEl.value.scrollTop = 0
}

/** A press in the list keeps its focus there, unless the pane just replaced the list. */
async function openFromList(target: "general" | number) {
  show(target)
  await nextTick()
  if (list.value?.$el.offsetParent === null) paneEl.value?.focus()
}

/** One step back: from the picker to the model, from the pane to the list. */
async function back() {
  if (picking.value) {
    picking.value = false
    void focusPane()
    return
  }
  paneOpen.value = false
  await nextTick()
  list.value?.$el.querySelector('[aria-current="true"]')?.focus()
}
useBackLayer(() => paneOpen.value, back, "(max-width: 767px)")
useBackLayer(() => picking.value, back)

async function openPicker() {
  picking.value = true
  await nextTick()
  if (paneEl.value) paneEl.value.scrollTop = 0
  // Not on touch, where focusing the search would open the keyboard over the list.
  const search = window.matchMedia("(pointer: fine)").matches
    ? paneEl.value?.querySelector<HTMLElement>("input[type='search']")
    : null
  ;(search ?? paneEl.value)?.focus()
}

/**
 * One callable model name, by the server's rule: 1-128 chars, no whitespace —
 * `/` is fine, a group endpoint has no provider/model resolution to collide
 * with (docs/providers.md § Model groups).
 */
function modelNameError(value: string): string | null {
  if (!value) return t("groups.error.modelName")
  if (value.length > MODEL_GROUP_MODEL_NAME_MAX) {
    return t("groups.error.modelNameLength", { max: MODEL_GROUP_MODEL_NAME_MAX })
  }
  if (/\s/.test(value)) return t("groups.error.modelNameWhitespace")
  return null
}

/**
 * What is wrong with a model's name, live for a bad or repeated one. An empty
 * name waits for a save attempt: a model just added has not been named yet.
 */
function nameErrorOf(model: ModelRow): string | null {
  const value = model.name.trim()
  if (!value && !attempted.value) return null
  const invalid = modelNameError(value)
  if (invalid) return invalid
  return models.value.some((m) => m !== model && m.name.trim() === value)
    ? t("groups.error.modelNameDuplicate", { name: value })
    : null
}

/** The list's warning dot: something in this model needs the user. */
function needsAttention(model: ModelRow): boolean {
  return (
    !!nameErrorOf(model) ||
    model.targets.some(accounts.isMissingAccount) ||
    (attempted.value && !model.targets.length)
  )
}

const flagged = computed(() => new Set(models.value.filter(needsAttention).map((m) => m.uid)))

/** Adds an unnamed model and opens it on its name. */
async function addModel() {
  error.value = null
  if (models.value.length >= MODEL_GROUP_MODELS_MAX) {
    error.value = t("groups.error.modelsMax", { max: MODEL_GROUP_MODELS_MAX })
    return
  }
  const row = toModelRow({ name: "", targets: [] })
  models.value.push(row)
  show(row.uid)
  await nextTick()
  paneEl.value?.querySelector("input")?.focus()
}

/** The neighbour opens in its place; below 768px that is the list again. */
function removeModel(model: ModelRow) {
  const index = models.value.indexOf(model)
  models.value.splice(index, 1)
  error.value = null
  selected.value = (models.value[index] ?? models.value[index - 1])?.uid ?? "general"
  void back()
}

/* --- Save / delete -------------------------------------------------------- */

/** Mirrors the server rule so a violation never costs a round trip. */
function validateName(): string | null {
  const value = name.value.trim()
  if (!value) return t("groups.error.name")
  if (value.length > MODEL_GROUP_NAME_MAX) {
    return t("groups.error.nameLength", { max: MODEL_GROUP_NAME_MAX })
  }
  return null
}

function validateSlug(): string | null {
  const value = slug.value.trim()
  if (!value) return t("groups.error.slug")
  if (!MODEL_GROUP_SLUG_RE.test(value) || value.length < 2 || value.length > 32) {
    return t("groups.error.slugFormat")
  }
  return null
}

/**
 * A rejected write answers with a single `error` string rather than a field map
 * (docs/auth.md § Model groups), so the message is placed by what it is about:
 * anything naming the slug lands on the slug field, anything naming the group's
 * name lands on the name field, and everything else is a banner.
 */
function applyServerError(e: unknown, fallback: string) {
  const message = e instanceof ApiError && e.status === 400 ? e.message : null
  if (!message) {
    error.value = fallback
    return
  }
  if (/^slug\b/i.test(message)) slugError.value = message
  else if (/^name\b|^a model group named/i.test(message)) nameError.value = message
  else {
    error.value = message
    return
  }
  show("general")
}

/** Shows the first thing the server would refuse. Returns whether there is one. */
function revealProblem(): boolean {
  nameError.value = validateName()
  slugError.value = validateSlug()
  if (nameError.value || slugError.value) {
    show("general")
    return true
  }
  if (!models.value.length) {
    error.value = t("groups.error.modelsMin")
    return true
  }
  const bad = models.value.find((m) => nameErrorOf(m) || !m.targets.length)
  if (bad) show(bad.uid)
  return !!bad
}

async function submit() {
  if (saving.value || deleting.value) return
  error.value = null
  attempted.value = true
  if (revealProblem()) {
    void focusPane()
    return
  }

  saving.value = true
  try {
    const body = {
      name: name.value.trim(),
      slug: slug.value.trim(),
      // `account_label` is read-only display data — it goes no further than
      // this dialog.
      models: models.value.map((m) => ({
        name: m.name.trim(),
        targets: m.targets.map((t) => ({ model: t.model, account_id: t.account_id })),
      })),
      strategy,
      mcp_account_id: mcpAccountId.value || null,
      ...(showLaunch.value ? { launch: launchChanges() } : {}),
    }
    if (props.group) await updateModelGroup(props.group.id, body)
    else await createModelGroup(body)
    emit("saved")
    emit("close")
  } catch (e) {
    applyServerError(e, t("groups.error.save"))
    void focusPane()
  } finally {
    saving.value = false
  }
}

async function remove() {
  if (!props.group || deleting.value) return
  const confirmed = await confirm({
    title: t("groups.deleteTitle"),
    message: t("groups.deleteConfirm"),
    confirmLabel: t("groups.deleteAction"),
  })
  if (!confirmed) return
  error.value = null
  deleting.value = true
  try {
    await deleteModelGroup(props.group.id)
    emit("saved")
    emit("close")
  } catch {
    error.value = t("groups.error.delete")
  } finally {
    deleting.value = false
  }
}
</script>

<template>
  <Modal
    size="lg"
    flush
    :title="isEdit ? t('groups.dialog.editTitle') : t('groups.create')"
    @close="emit('close')"
  >
    <!-- Inert while a write is in flight: nothing may change under it. -->
    <div class="board" :class="{ 'pane-open': paneOpen }" :inert="saving || deleting">
      <GroupSectionList
        ref="list"
        class="list"
        :models="models"
        :selected="selected"
        :general-flagged="!!(nameError || slugError)"
        :flagged="flagged"
        @open="openFromList"
        @add="addModel"
      />

      <section
        ref="paneEl"
        class="pane"
        tabindex="-1"
        :aria-label="paneTitle"
        @keydown.esc="picking && ($event.stopPropagation(), back())"
      >
        <GroupTargetPicker
          v-if="picking && selectedModel"
          v-model:provider="providerFilter"
          v-model:account="accountFilter"
          :model="selectedModel"
          :title="paneTitle"
          :catalog="catalog"
          :accounts="accounts"
          @back="back"
          @error="error = $event"
        />
        <template v-else>
          <GroupPaneHead :title="paneTitle" @back="back" />
          <GroupModelForm
            v-if="selectedModel"
            :key="selectedModel.uid"
            class="form"
            :model="selectedModel"
            :accounts="accounts"
            :name-error="nameErrorOf(selectedModel)"
            :show-missing-targets="attempted"
            @remove="removeModel(selectedModel)"
            @pick="openPicker"
            @error="error = $event"
            @focus-lost="focusPane"
          />
          <GroupGeneralForm
            v-else
            v-model:name="name"
            v-model:slug="slug"
            v-model:mcp-account-id="mcpAccountId"
            v-model:launch="launch"
            class="form"
            :accounts="accounts"
            :name-error="nameError"
            :slug-error="slugError"
            :mcp-account-label="group?.mcp_account_label ?? null"
            :show-launch="showLaunch"
            @submit="submit"
          />
        </template>
      </section>
    </div>

    <!-- Under both columns: below 768px only one of them is on screen. -->
    <div v-if="error" class="error">
      <Banner tone="error">{{ error }}</Banner>
    </div>

    <template #footer>
      <!-- Edit only, and pushed to the far end of the footer: a destructive
           action must not sit against Save where a mis-aimed click lands. -->
      <AppButton
        v-if="isEdit"
        class="delete"
        variant="danger"
        :loading="deleting"
        :disabled="saving"
        @click="remove"
      >
        {{ t("groups.delete") }}
      </AppButton>
      <AppButton variant="ghost" :disabled="saving || deleting" @click="emit('close')">
        {{ t("action.cancel") }}
      </AppButton>
      <AppButton variant="primary" :loading="saving" :disabled="deleting" @click="submit">
        {{ isEdit ? t("groups.dialog.save") : t("groups.create") }}
      </AppButton>
    </template>
  </Modal>
</template>

<style scoped>
/* A fixed height, so moving between a short and a long model never resizes the
   dialog. It shrinks when the panel's own cap leaves less. */
.board {
  display: grid;
  grid-template-columns: 260px minmax(0, 1fr);
  flex: 0 1 auto;
  height: 600px;
  min-height: 0;
}

.pane {
  min-width: 0;
  min-height: 0;
  overflow-y: auto;
  overscroll-behavior: contain;
  outline: none;
}

.form {
  display: grid;
  grid-template-columns: minmax(0, 1fr);
  gap: var(--space-5);
  padding: var(--space-5);
}

.error {
  flex-shrink: 0;
  padding: var(--space-3) var(--space-5);
  border-top: 1px solid var(--border);
}

/* The footer packs its buttons to the right; the auto margin is what separates
   Delete from Cancel/Save rather than a gap nobody else in the app has. */
.delete {
  margin-right: auto;
}

/* One at a time: the list, or what was opened from it. */
@media (max-width: 767px) {
  .board {
    grid-template-columns: minmax(0, 1fr);
  }

  .board:not(.pane-open) .pane,
  .board.pane-open .list {
    display: none;
  }

  .form {
    padding: var(--space-4);
  }
}

/* The sheet is as tall as Modal lets it be; the board takes what is left. */
@media (max-width: 640px) {
  .board {
    height: 92dvh;
  }
}
</style>
