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
import { useAccounts } from "@/composables/useAccounts"
import { useAuth } from "@/composables/useAuth"
import { reachableSharedCli, useCli } from "@/composables/useCli"
import { reachableShared, useCustomProviders } from "@/composables/useCustomProviders"
import { useConfirm } from "@/composables/useConfirm"
import { PROVIDER_NAME_KEY, useI18n } from "@/i18n"
import {
  ApiError,
  createModelGroup,
  deleteModelGroup,
  groupBaseUrls,
  updateModelGroup,
} from "@/services/api"
import {
  DEFAULT_ROUTING_STRATEGY,
  MODEL_GROUP_MODEL_NAME_MAX,
  MODEL_GROUP_MODELS_MAX,
  MODEL_GROUP_NAME_MAX,
  MODEL_GROUP_SLUG_RE,
  MODEL_GROUP_TARGETS_MAX,
  PROVIDERS,
  PROVIDER_IDS,
  type CatalogModel,
  type LaunchSettings,
  type ModelGroup,
  type ModelGroupTarget,
  type ProviderAccount,
  type ProviderId,
  type RoutingStrategy,
} from "@/types"
import ActionIcon from "./ui/ActionIcon.vue"
import AppButton from "./ui/AppButton.vue"
import Banner from "./ui/Banner.vue"
import FormField from "./ui/FormField.vue"
import Modal from "./ui/Modal.vue"
import TextInput from "./ui/TextInput.vue"
import { useBackLayer } from "@/services/backLayers"

const props = defineProps<{
  /** null/omitted = create mode. A group = edit mode, prefilled from it. */
  group?: ModelGroup | null
  /** The catalog the page already holds — the picker's source, filtered client-side. */
  catalog: CatalogModel[]
}>()

const emit = defineEmits<{ close: []; saved: [] }>()

const { t } = useI18n()
const confirm = useConfirm()
const { user } = useAuth()
const accounts = useAccounts()
const customProviders = useCustomProviders()
const cli = useCli()

/**
 * How many models the picker draws per provider: a ceiling on what a large
 * provider costs to render. The search is how anything past it is reached.
 */
const MAX_MODELS = 50

const isEdit = computed(() => !!props.group)

/**
 * Rows carry a `uid` the group itself never has: list and target rows are
 * keyed by it, so renames and re-pins edit the row in place instead of
 * replacing it — and take the control the user is holding down with them.
 */
type TargetRow = ModelGroupTarget & { uid: number }
/** `autoName` is the name a pick filled in, so undoing that pick can take it back. */
type ModelRow = { uid: number; name: string; targets: TargetRow[]; autoName?: string }

let nextUid = 0

function toTargetRow(target: ModelGroupTarget): TargetRow {
  return { ...target, uid: nextUid++ }
}

function toModelRow(model: { name: string; targets: ModelGroupTarget[] }): ModelRow {
  return { uid: nextUid++, name: model.name, targets: model.targets.map(toTargetRow) }
}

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
const listEl = ref<HTMLElement | null>(null)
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

/**
 * The accounts the MCP select offers: the viewer's own Claude Code rows only. A row shared
 * with them is never offered — its connectors are the sharer's own mail and files
 * (docs/mcp-connectors.md).
 */
const mcpAccounts = computed(() =>
  (accounts.byProvider["claude-code"].data?.accounts ?? []).filter((a) => !a.share),
)

/** Picker state: "" is every provider, and "" is any of its accounts. */
const providerFilter = ref("")
const accountFilter = ref("")
const query = ref("")

const saving = ref(false)
const deleting = ref(false)
const nameError = ref<string | null>(null)
const slugError = ref<string | null>(null)
/** A save was refused, so an empty name or target list now reads as an error. */
const attempted = ref(false)
const error = ref<string | null>(null)
/** The move buttons' only feedback for a screen-reader user. */
const announcement = ref("")

/**
 * A target's shape, mirroring the server's `split_model_id`: a prefix and an
 * upstream id either side of the first "/", both non-empty. The upstream half
 * may itself contain further slashes.
 */
function isTargetId(value: string): boolean {
  const slash = value.indexOf("/")
  return slash > 0 && slash < value.length - 1
}

/** Text before the first "/" — a builtin provider id, or a custom slug. */
function prefixOf(model: string): string {
  const slash = model.indexOf("/")
  return slash === -1 ? "" : model.slice(0, slash)
}

/** The builtin behind a provider key, or null when it is a custom endpoint's slug. */
function asBuiltin(key: string): ProviderId | null {
  return PROVIDER_IDS.includes(key as ProviderId) ? (key as ProviderId) : null
}

/* --- Endpoint preview ----------------------------------------------------- */

/**
 * The two live base URLs the typed slug produces — updated as the user types,
 * so the field answers "where will clients point" before Save. A blank slug
 * previews with a placeholder token rather than a broken URL.
 */
const endpointPreview = computed(() => {
  const value = slug.value.trim() || "<slug>"
  const urls = groupBaseUrls(value)
  return [
    { label: "OpenAI", url: urls.openai },
    { label: "Anthropic", url: urls.anthropic },
  ]
})

/* --- Providers, accounts, models (picker) --------------------------------- */

/**
 * Endpoints other users share with the viewer that a target can reach: a
 * shadowed one is never routed to, so offering it would add a dead target.
 */
const sharedTargets = computed(() => reachableShared(customProviders.state.shared))

/** The same for CLI providers shared with the viewer. */
const sharedCliTargets = computed(() => reachableSharedCli(cli.state.shared))

/** Every prefix a target may carry: builtins in declared order, then custom endpoints, CLI providers, and what teammates share (docs/cli.md). */
const providers = computed(() => [
  ...PROVIDERS.map((p) => ({ id: p.id as string, label: t(PROVIDER_NAME_KEY[p.id]) })),
  ...(customProviders.state.data ?? []).map((cp) => ({ id: cp.slug, label: cp.name })),
  ...(cli.state.providers ?? []).map((cp) => ({ id: cp.slug, label: cp.name })),
  ...sharedTargets.value.map((sp) => ({ id: sp.slug, label: sp.name })),
  ...sharedCliTargets.value.map((sp) => ({ id: sp.slug, label: sp.name })),
])

/**
 * One account a target can run on, named the way the user named it. `pin` is
 * false for a shared endpoint, whose one key the unpinned target already means
 * (docs/providers.md § Model groups).
 */
type AccountOption = { id: string; label: string; pin: boolean }

/** The user's own name wins, then the upstream identity, then a short id. */
function accountName(account: ProviderAccount): string {
  return account.custom_label || account.label || account.id.slice(0, 8)
}

/** A name and who shares it, on one line: a native option holds nothing richer. */
function sharedName(label: string, owner: string): string {
  return `${label} · ${t("providers.account.shared", { owner })}`
}

/**
 * The accounts behind a provider key. A builtin's are its accounts in pool
 * order, the rows teammates share with the viewer among them; every other
 * provider is one key, so it has one entry.
 */
function accountsFor(providerKey: string): AccountOption[] {
  const builtin = asBuiltin(providerKey)
  if (builtin) {
    return (accounts.byProvider[builtin].data?.accounts ?? []).map((a) => ({
      id: a.id,
      label: a.share ? sharedName(accountName(a), a.share.ownerLabel) : accountName(a),
      pin: true,
    }))
  }
  const own =
    (customProviders.state.data ?? []).find((cp) => cp.slug === providerKey) ??
    (cli.state.providers ?? []).find((cp) => cp.slug === providerKey)
  if (own?.account_id) return [{ id: own.account_id, label: own.name, pin: true }]
  const shared =
    sharedTargets.value.find((sp) => sp.slug === providerKey) ??
    sharedCliTargets.value.find((sp) => sp.slug === providerKey)
  if (shared) {
    return [
      { id: shared.account_id, label: sharedName(shared.name, shared.share.ownerLabel), pin: false },
    ]
  }
  return []
}

/** The picker's account choice: only a builtin has a pool to choose from. */
const pickerAccounts = computed(() =>
  asBuiltin(providerFilter.value) ? accountsFor(providerFilter.value) : [],
)

/** Why a builtin offers no account choice yet: still loading, or the load failed. */
const pickerAccountsNote = computed(() => {
  const builtin = asBuiltin(providerFilter.value)
  if (!builtin || accounts.byProvider[builtin].data) return null
  return accounts.byProvider[builtin].error ? t("providers.error.load", { provider: t(PROVIDER_NAME_KEY[builtin]) }) : t("app.loading")
})

const trimmedQuery = computed(() => query.value.trim())

/** The providers with anything in the catalog: the picker's provider choice. */
const catalogProviders = computed(() => {
  const listed = new Set(props.catalog.map((m) => m.provider))
  return providers.value.filter((p) => listed.has(p.id))
})

/**
 * The picker's list, one section per provider.
 *
 * `display_name` is a **search key only** — the list renders the id alone
 * (docs/admin-ui.md § Groups page), but "Opus 4.8" still has to find
 * `claude-opus-4-8`, so the friendly name stays in the match.
 */
const pickerSections = computed(() => {
  const q = trimmedQuery.value.toLowerCase()
  return catalogProviders.value
    .filter((p) => !providerFilter.value || p.id === providerFilter.value)
    .map((p) => ({
      ...p,
      models: props.catalog
        .filter(
          (m) =>
            m.provider === p.id &&
            isTargetId(m.id) &&
            (m.id.toLowerCase().includes(q) || m.display_name.toLowerCase().includes(q)),
        )
        .slice(0, MAX_MODELS),
    }))
    .filter((p) => p.models.length > 0)
})

/* --- Loading ------------------------------------------------------------- */

// In setup, not on mount: the watcher on the open model's targets loads at once,
// and the caches are read by user.
const userId = user.value?.id ?? null
accounts.setUserId(userId)
customProviders.setUserId(userId)
cli.setUserId(userId)

const requestedProviders = new Set<ProviderId>()

/**
 * Accounts are fetched per provider, once, and only for a provider the user
 * actually meets — the composables are cache-first, so a recent visit to
 * Providers costs nothing here.
 */
function ensureAccounts(providerKey: string) {
  const builtin = asBuiltin(providerKey)
  if (!builtin || requestedProviders.has(builtin)) return
  requestedProviders.add(builtin)
  void accounts.loadProvider(builtin)
}

onMounted(() => {
  void customProviders.load()
  void cli.load()
  // The MCP select lists the viewer's Claude Code accounts.
  ensureAccounts("claude-code")
  // A pin that no longer resolves is flagged in the list, before its model is opened.
  for (const model of models.value) {
    for (const target of model.targets) {
      if (target.account_id) ensureAccounts(prefixOf(target.model))
    }
  }
})

watch(providerFilter, (key) => {
  accountFilter.value = ""
  ensureAccounts(key)
})

/* --- Group models --------------------------------------------------------- */

const selectedModel = computed<ModelRow | null>(
  () => models.value.find((m) => m.uid === selected.value) ?? null,
)

/** Each row of the open model offers its provider's accounts. */
watch(
  () => selectedModel.value?.targets.map((target) => prefixOf(target.model)) ?? [],
  (keys) => keys.forEach(ensureAccounts),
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
  if (listEl.value?.offsetParent === null) paneEl.value?.focus()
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
  listEl.value?.querySelector<HTMLElement>('[aria-current="true"]')?.focus()
}
useBackLayer(() => paneOpen.value, back, "(max-width: 767px)")
useBackLayer(() => picking.value, back)

async function openPicker() {
  query.value = ""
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
    model.targets.some(isMissingAccount) ||
    (attempted.value && !model.targets.length)
  )
}

/** Adds an unnamed model and opens it on its name. */
async function addModel() {
  error.value = null
  if (models.value.length >= MODEL_GROUP_MODELS_MAX) {
    error.value = t("groups.error.modelsMax", { max: MODEL_GROUP_MODELS_MAX })
    return
  }
  const row: ModelRow = { uid: nextUid++, name: "", targets: [] }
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

/* --- Targets --------------------------------------------------------------- */

/**
 * Identity the server dedupes on: model *and* account together, within one
 * group model. The separator is a NUL — never legal inside a model id or an
 * account id — written as an escape so this file stays plain text, exactly as
 * the server writes it.
 */
function identityOf(target: { model: string; account_id: string | null }): string {
  return `${target.model}\u0000${target.account_id ?? ""}`
}

/**
 * What a pinned target's account is called right now. The loaded accounts win over
 * `account_label`: the label is what the *last read* resolved, and they are
 * live — it also names an account the server had no label for at all, which
 * would otherwise read as removed. `null` only when nothing knows it any more.
 */
function pinnedLabel(target: ModelGroupTarget): string | null {
  if (!target.account_id) return null
  const known = accountsFor(prefixOf(target.model)).find((a) => a.id === target.account_id)
  return known ? known.label : target.account_label
}

/**
 * A pin whose account no longer resolves: neither the provider's accounts nor the
 * server's read-time label knows it (docs/auth.md § Model groups). It was
 * removed, or a share was turned off or withdrawn. The target is skipped at
 * request time, so the row warns and offers a re-pick; saving keeps the pin
 * as it is, so a share turned back on routes through it again.
 */
function isMissingAccount(target: ModelGroupTarget): boolean {
  return !!target.account_id && !pinnedLabel(target)
}

/** The target a pick would add: on the chosen account, else on the provider's default. */
function pickOf(model: CatalogModel): ModelGroupTarget {
  const options = accountsFor(model.provider)
  const account = asBuiltin(model.provider)
    ? options.find((a) => a.id === accountFilter.value)
    : options[0]
  return {
    model: model.id,
    account_id: account?.pin ? account.id : null,
    account_label: account?.pin ? account.label : null,
  }
}

function indexOfPick(row: ModelRow, model: CatalogModel): number {
  const identity = identityOf(pickOf(model))
  return row.targets.findIndex((target) => identityOf(target) === identity)
}

/** Adds the pick at the end, or takes it back out, so a mis-tap costs one more tap. */
function togglePick(row: ModelRow, model: CatalogModel) {
  error.value = null
  const index = indexOfPick(row, model)
  const upstreamName = model.id.slice(model.id.indexOf("/") + 1)
  if (index !== -1) {
    row.targets.splice(index, 1)
    if (row.name === row.autoName && row.name === upstreamName) row.name = ""
    return
  }
  if (row.targets.length >= MODEL_GROUP_TARGETS_MAX) {
    error.value = t("groups.error.targetsMax", { max: MODEL_GROUP_TARGETS_MAX })
    return
  }
  row.targets.push(toTargetRow(pickOf(model)))
  // Most names are the upstream's own, so an unnamed model takes the first pick's.
  if (!row.name.trim()) row.name = row.autoName = upstreamName
}

/**
 * The accounts a target can be moved to, with the pool first for a builtin. An
 * account another row of this model already uses is disabled, since the pair
 * would be a duplicate. The current pin is always listed, so a select never
 * silently drops it.
 */
function accountChoices(row: ModelRow, target: ModelGroupTarget) {
  const key = prefixOf(target.model)
  const options = accountsFor(key).map((a) => ({ value: a.pin ? a.id : "", label: a.label }))
  if (asBuiltin(key)) options.unshift({ value: "", label: t("groups.account.any") })
  if (target.account_id && !options.some((o) => o.value === target.account_id)) {
    options.push({
      value: target.account_id,
      label: target.account_label ?? t("groups.account.missing"),
    })
  }
  return options.map((o) => ({
    ...o,
    disabled: row.targets.some(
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
    accountsFor(prefixOf(target.model)).find((a) => a.id === accountId)?.label ?? null
}

/** What a target of a one-key provider says in place of the account select. */
function accountText(target: ModelGroupTarget): string {
  return (
    pinnedLabel(target) ??
    accountsFor(prefixOf(target.model))[0]?.label ??
    t("groups.account.any")
  )
}

function removeTarget(model: ModelRow, index: number) {
  model.targets.splice(index, 1)
  error.value = null
  announcement.value = ""
  void focusPane()
}

async function move(model: ModelRow, from: number, to: number, event: Event) {
  const button = event.currentTarget as HTMLButtonElement
  const [moved] = model.targets.splice(from, 1)
  if (!moved) return
  model.targets.splice(to, 0, moved)
  announcement.value = t("groups.dialog.moved", {
    target: moved.model,
    position: to + 1,
    total: model.targets.length,
  })
  // Moving the row's element drops focus, and at either end the button is now disabled.
  await nextTick()
  if (button.disabled) paneEl.value?.focus()
  else button.focus()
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
      <nav ref="listEl" class="list" :aria-label="t('groups.dialog.sectionsLabel')">
        <button
          type="button"
          class="item"
          :class="{ active: selected === 'general' }"
          :aria-current="selected === 'general' ? 'true' : undefined"
          @click="openFromList('general')"
        >
          <span class="item-text">
            <span class="item-name">{{ t("groups.dialog.generalLabel") }}</span>
          </span>
          <span v-if="nameError || slugError" class="item-dot">
            <span class="sr-only">{{ t("groups.dialog.needsAttention") }}</span>
          </span>
          <ActionIcon name="chevron-right" class="item-chevron" />
        </button>

        <div class="list-head">
          <h3 class="list-title">{{ t("groups.dialog.modelsLabel") }}</h3>
          <AppButton
            icon-only
            size="sm"
            variant="ghost"
            :label="t('groups.dialog.addModel')"
            @click="addModel"
          >
            <template #icon><ActionIcon name="plus" /></template>
          </AppButton>
        </div>

        <button
          v-for="model in models"
          :key="model.uid"
          type="button"
          class="item"
          :class="{ active: selected === model.uid }"
          :aria-current="selected === model.uid ? 'true' : undefined"
          @click="openFromList(model.uid)"
        >
          <span class="item-text">
            <span v-if="model.name.trim()" class="item-name mono" :title="model.name">{{ model.name }}</span>
            <span v-else class="item-name">{{ t("groups.dialog.newModel") }}</span>
            <!-- Where the name goes first, and how many it can fall back to. -->
            <span v-if="model.targets.length" class="item-sub">
              <span class="item-target" :title="model.targets[0]!.model">{{ model.targets[0]!.model }}</span>
              <span v-if="model.targets.length > 1" class="tabular">+{{ model.targets.length - 1 }}</span>
            </span>
            <span v-else class="item-sub">{{ t("groups.dialog.targetsEmpty") }}</span>
          </span>
          <span v-if="needsAttention(model)" class="item-dot">
            <span class="sr-only">{{ t("groups.dialog.needsAttention") }}</span>
          </span>
          <ActionIcon name="chevron-right" class="item-chevron" />
        </button>
      </nav>

      <section
        ref="paneEl"
        class="pane"
        tabindex="-1"
        :aria-label="paneTitle"
        @keydown.esc="picking && ($event.stopPropagation(), back())"
      >
        <!-- The way back, in reach at any scroll depth. Beside the list only
             the picker needs one. -->
        <header class="pane-head" :class="{ picking }">
          <div class="pane-bar">
            <AppButton icon-only size="sm" variant="ghost" :label="t('groups.dialog.back')" @click="back">
              <template #icon><ActionIcon name="chevron-left" /></template>
            </AppButton>
            <h3 class="pane-title">{{ paneTitle }}</h3>
          </div>
          <div v-if="picking" class="filters">
            <TextInput
              v-model="query"
              type="search"
              class="filter-search"
              :placeholder="t('groups.dialog.searchPlaceholder')"
              :aria-label="t('groups.dialog.searchPlaceholder')"
            />
            <select v-model="providerFilter" class="select" :aria-label="t('groups.dialog.providerLabel')">
              <option value="">{{ t("groups.dialog.allProviders") }}</option>
              <option v-for="p in catalogProviders" :key="p.id" :value="p.id">{{ p.label }}</option>
            </select>
            <span v-if="pickerAccountsNote" class="filter-note" role="status">{{ pickerAccountsNote }}</span>
            <select
              v-if="pickerAccounts.length"
              v-model="accountFilter"
              class="select"
              :aria-label="t('groups.dialog.accountFilterLabel')"
            >
              <option value="">{{ t("groups.account.any") }}</option>
              <option v-for="a in pickerAccounts" :key="a.id" :value="a.id">{{ a.label }}</option>
            </select>
          </div>
        </header>

        <!-- The picker: every provider's models in one list. -->
        <template v-if="picking && selectedModel">
          <section v-for="group in pickerSections" :key="group.id" :aria-label="group.label">
            <h4 v-if="!providerFilter" class="group-title">{{ group.label }}</h4>
            <ul class="rows">
              <li v-for="model in group.models" :key="model.id">
                <button
                  type="button"
                  class="pick"
                  :aria-pressed="indexOfPick(selectedModel, model) !== -1"
                  @click="togglePick(selectedModel, model)"
                >
                  <code class="mono pick-id">{{ model.id }}</code>
                  <ActionIcon :name="indexOfPick(selectedModel, model) !== -1 ? 'check' : 'plus'" />
                </button>
              </li>
            </ul>
          </section>
          <p v-if="!pickerSections.length" class="empty">
            {{
              trimmedQuery
                ? t("groups.dialog.noMatches", { query: trimmedQuery })
                : t("groups.dialog.catalogEmpty")
            }}
          </p>
        </template>

        <!-- One model: its name, then its targets in the order they are tried. -->
        <div v-else-if="selectedModel" :key="selectedModel.uid" class="form">
          <div class="name-row">
            <FormField
              v-slot="field"
              :label="t('groups.dialog.modelField')"
              :error="nameErrorOf(selectedModel) ?? undefined"
            >
              <TextInput
                :id="field.id"
                v-model="selectedModel.name"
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
              :label="t('groups.dialog.removeModelNamed', { name: selectedModel.name })"
              @click="removeModel(selectedModel)"
            >
              {{ t("groups.dialog.removeModel") }}
            </AppButton>
          </div>

          <div class="targets">
            <h4 class="targets-title">{{ t("groups.dialog.targetsLabel") }}</h4>
            <!-- The position is the routing rule, so it is real text in the
                 row rather than a list marker: `list-style: none` drops list
                 semantics in Safari, and the number must survive. -->
            <ol v-if="selectedModel.targets.length" class="rows">
              <li v-for="(target, index) in selectedModel.targets" :key="target.uid" class="target">
                <span class="pos tabular">{{ index + 1 }}</span>
                <code class="mono target-id">{{ target.model }}</code>
                <div class="target-account">
                  <select
                    v-if="asBuiltin(prefixOf(target.model)) || isMissingAccount(target)"
                    class="select account"
                    :class="{ missing: isMissingAccount(target) }"
                    :aria-label="t('groups.dialog.accountLabel', { target: target.model })"
                    :value="target.account_id ?? ''"
                    @change="setAccount(target, ($event.target as HTMLSelectElement).value)"
                  >
                    <option
                      v-for="option in accountChoices(selectedModel, target)"
                      :key="option.value"
                      :value="option.value"
                      :disabled="option.disabled"
                    >
                      {{ option.label }}
                    </option>
                  </select>
                  <span v-else class="account-text">{{ accountText(target) }}</span>
                  <span v-if="isMissingAccount(target)" class="target-warning">
                    {{ t("groups.account.skipped") }}
                  </span>
                </div>
                <div class="target-actions">
                  <template v-if="selectedModel.targets.length > 1">
                    <AppButton
                      icon-only
                      size="sm"
                      variant="ghost"
                      :label="t('groups.dialog.moveUp', { target: target.model })"
                      :disabled="index === 0"
                      @click="move(selectedModel, index, index - 1, $event)"
                    >
                      <template #icon><ActionIcon name="arrow-up" /></template>
                    </AppButton>
                    <AppButton
                      icon-only
                      size="sm"
                      variant="ghost"
                      :label="t('groups.dialog.moveDown', { target: target.model })"
                      :disabled="index === selectedModel.targets.length - 1"
                      @click="move(selectedModel, index, index + 1, $event)"
                    >
                      <template #icon><ActionIcon name="arrow-down" /></template>
                    </AppButton>
                  </template>
                  <AppButton
                    icon-only
                    size="sm"
                    variant="ghost"
                    :label="t('groups.dialog.removeTarget', { target: target.model })"
                    @click="removeTarget(selectedModel, index)"
                  >
                    <template #icon><ActionIcon name="close" /></template>
                  </AppButton>
                </div>
              </li>
            </ol>
            <p v-if="attempted && !selectedModel.targets.length" class="targets-error" role="alert">
              {{ t("groups.error.modelNeedsTargets") }}
            </p>
            <AppButton class="add-target" @click="openPicker">
              <template #icon><ActionIcon name="plus" /></template>
              {{ t("groups.dialog.addTarget") }}
            </AppButton>
          </div>
        </div>

        <!-- The group itself: its name, where clients point, how it launches. -->
        <div v-else class="form">
          <FormField v-slot="field" :label="t('groups.dialog.nameLabel')" :error="nameError ?? undefined">
            <TextInput
              :id="field.id"
              v-model="name"
              :placeholder="t('groups.dialog.namePlaceholder')"
              :described-by="field.describedBy"
              :invalid="field.invalid"
              @enter="submit"
            />
          </FormField>

          <div class="slug">
            <FormField v-slot="field" :label="t('groups.dialog.slugLabel')" :error="slugError ?? undefined">
              <TextInput
                :id="field.id"
                v-model="slug"
                mono
                autocapitalize="off"
                spellcheck="false"
                :placeholder="t('groups.dialog.slugPlaceholder')"
                :described-by="field.describedBy"
                :invalid="field.invalid"
                @enter="submit"
              />
            </FormField>
            <!-- The URLs the slug produces, live as the user types — wire values,
                 not copy, so they render the same in every locale. -->
            <dl class="endpoints">
              <div v-for="entry in endpointPreview" :key="entry.label" class="endpoint">
                <dt>{{ entry.label }}</dt>
                <dd class="mono">{{ entry.url }}</dd>
              </div>
            </dl>
          </div>

          <!-- Whose claude.ai connectors this group's Claude Code launches get. Own
               accounts only: a shared row's connectors are its owner's mail and files. -->
          <FormField v-slot="field" :label="t('groups.dialog.mcpLabel')">
            <select :id="field.id" v-model="mcpAccountId" class="select" :aria-describedby="field.describedBy">
              <option value="">{{ t("groups.dialog.mcpNone") }}</option>
              <option
                v-if="mcpAccountId && !mcpAccounts.some((a) => a.id === mcpAccountId)"
                :value="mcpAccountId"
              >
                {{ props.group?.mcp_account_label || mcpAccountId }}
              </option>
              <option v-for="account in mcpAccounts" :key="account.id" :value="account.id">
                {{ accountName(account) }}
              </option>
            </select>
          </FormField>

          <fieldset v-if="showLaunch" class="launch">
            <legend>{{ t("groups.dialog.launchLabel") }}</legend>
            <label class="check">
              <input v-model="launch.chrome" type="checkbox" />
              <span>{{ t("groups.dialog.launchChrome") }}</span>
            </label>
            <label class="check">
              <input v-model="launch.remote_control" type="checkbox" />
              <span>{{ t("groups.dialog.launchRemoteControl") }}</span>
            </label>
            <label class="check">
              <input v-model="launch.separate_model" type="checkbox" />
              <span>{{ t("groups.dialog.launchSeparateModel") }}</span>
            </label>
          </fieldset>
        </div>

        <!-- Outside the list above so it survives its rerender. -->
        <span class="sr-only" role="status" aria-live="polite">{{ announcement }}</span>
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

/* --- List ------------------------------------------------------------------ */

.list {
  display: flex;
  flex-direction: column;
  gap: 2px;
  min-height: 0;
  padding: var(--space-2);
  overflow-y: auto;
  overscroll-behavior: contain;
  background: var(--surface-2);
  border-right: 1px solid var(--border);
}

.list-head {
  display: flex;
  align-items: center;
  justify-content: space-between;
  flex-shrink: 0;
  padding: var(--space-3) 0 var(--space-1) var(--space-2);
}

.list-title,
.targets-title,
.group-title {
  margin: 0;
  color: var(--text-secondary);
  font-size: var(--text-xs);
  font-weight: var(--weight-medium);
}

.item {
  display: flex;
  align-items: center;
  gap: var(--space-2);
  flex-shrink: 0;
  width: 100%;
  min-height: 34px;
  padding: var(--space-2);
  border: none;
  border-radius: var(--radius-sm);
  background: transparent;
  color: var(--text-secondary);
  font: inherit;
  text-align: left;
  cursor: pointer;
  transition: background var(--duration-fast) var(--ease);
}

.item:hover {
  background: var(--hover);
}

.item-text {
  display: grid;
  flex: 1;
  gap: 2px;
  min-width: 0;
}

.item-name,
.item-target {
  min-width: 0;
  overflow: hidden;
  text-overflow: ellipsis;
  white-space: nowrap;
}

.item-name {
  font-size: var(--text-sm);
}

.item-name.mono {
  font-size: var(--text-xs);
}

/* Fill and a weight step, like the Settings dialog's list: never colour alone. */
.item.active {
  background: var(--hover);
  color: var(--text);
}

.item.active .item-name {
  font-weight: var(--weight-semibold);
}

.item-sub {
  display: flex;
  gap: var(--space-2);
  min-width: 0;
  color: var(--muted);
  font-size: var(--text-2xs);
}

.item-dot {
  flex-shrink: 0;
  width: 8px;
  height: 8px;
  border-radius: var(--radius-full);
  background: var(--warn);
}

.item-chevron {
  display: none;
  flex-shrink: 0;
  width: 16px;
  height: 16px;
  color: var(--faint);
}

/* --- Pane ------------------------------------------------------------------ */

.pane {
  min-width: 0;
  min-height: 0;
  overflow-y: auto;
  overscroll-behavior: contain;
  outline: none;
}

.pane-head {
  position: sticky;
  top: 0;
  z-index: 1;
  display: none;
  background: var(--surface);
  border-bottom: 1px solid var(--border);
}

.pane-head.picking {
  display: block;
}

.pane-bar {
  display: flex;
  align-items: center;
  gap: var(--space-2);
  padding: var(--space-2) var(--space-5) var(--space-2) var(--space-3);
}

.pane-title {
  min-width: 0;
  margin: 0;
  overflow: hidden;
  text-overflow: ellipsis;
  white-space: nowrap;
  font-size: var(--text-sm);
  font-weight: var(--weight-semibold);
}

.form {
  display: grid;
  grid-template-columns: minmax(0, 1fr);
  gap: var(--space-5);
  padding: var(--space-5);
}

.name-row {
  display: grid;
  grid-template-columns: minmax(0, 1fr) auto;
  gap: var(--space-2);
}

/* Level with the input, whether or not an error sits under it. */
.name-row > :deep(.btn) {
  margin-top: calc(var(--text-xs) * 1.5 + var(--space-2));
}

.slug {
  display: grid;
  gap: var(--space-3);
}

.endpoints {
  display: grid;
  gap: var(--space-1);
  margin: 0;
  font-size: var(--text-xs);
}

.endpoint {
  display: grid;
  grid-template-columns: 72px minmax(0, 1fr);
  align-items: baseline;
}

.endpoint dt {
  color: var(--text-secondary);
}

.endpoint dd {
  margin: 0;
  font-size: var(--text-xs);
  overflow-wrap: anywhere;
}

/* A field like the ones above it: the legend is its label. */
.launch {
  display: grid;
  gap: var(--space-3);
  min-width: 0;
  margin: 0;
  padding: 0;
  border: 0;
}

.launch legend {
  padding: 0 0 var(--space-3);
  color: var(--text-secondary);
  font-size: var(--text-xs);
  font-weight: var(--weight-medium);
}

.check {
  display: flex;
  align-items: center;
  gap: var(--space-3);
  font-size: var(--text-sm);
  cursor: pointer;
}

.check input {
  flex-shrink: 0;
  width: 16px;
  height: 16px;
  margin: 0;
  accent-color: var(--accent);
}

/* --- Targets --------------------------------------------------------------- */

.targets {
  display: grid;
  grid-template-columns: minmax(0, 1fr);
  justify-items: start;
  gap: var(--space-2);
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

/* --- Picker ---------------------------------------------------------------- */

.filters {
  display: flex;
  flex-wrap: wrap;
  gap: var(--space-2);
  padding: 0 var(--space-5) var(--space-3);
}

.filter-search {
  flex: 1 1 100%;
}

.filter-note {
  align-self: center;
  flex: 1 1 0;
  color: var(--muted);
  font-size: var(--text-xs);
}

.filters .select {
  flex: 1 1 0;
  width: auto;
  min-width: 0;
}

.group-title {
  padding: var(--space-4) var(--space-5) var(--space-1);
}

.pick {
  display: flex;
  align-items: center;
  justify-content: space-between;
  gap: var(--space-3);
  width: 100%;
  min-height: 34px;
  padding: var(--space-1) var(--space-5);
  border: none;
  background: transparent;
  color: var(--text);
  text-align: left;
  cursor: pointer;
}

.pick:hover {
  background: var(--hover);
}

.pick:focus-visible {
  outline-offset: -3px;
}

.pick-id {
  min-width: 0;
  font-size: var(--text-xs);
  overflow-wrap: anywhere;
}

.pick svg {
  flex-shrink: 0;
  width: 16px;
  height: 16px;
  color: var(--faint);
}

.pick[aria-pressed="true"] {
  font-weight: var(--weight-semibold);
}

.pick[aria-pressed="true"] svg {
  color: var(--ok);
}

.empty {
  margin: 0;
  padding: var(--space-5);
  color: var(--muted);
  font-size: var(--text-sm);
  overflow-wrap: anywhere;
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

  .list {
    background: var(--surface);
    border-right: none;
  }

  .item {
    min-height: 52px;
    padding: var(--space-2) var(--space-3);
  }

  /* Nothing is open yet, so no row reads as selected. */
  .item.active {
    background: transparent;
  }

  .item.active .item-name {
    font-weight: inherit;
  }

  .item-name,
  .item-name.mono {
    color: var(--text);
    font-size: var(--text-base);
  }

  .item-sub {
    font-size: var(--text-xs);
  }

  .item-chevron {
    display: block;
  }

  .list-head {
    padding-left: var(--space-3);
  }

  .pane-head {
    display: block;
  }

  .form {
    padding: var(--space-4);
  }

  .filters,
  .group-title,
  .pick {
    padding-inline: var(--space-4);
  }
}

/* The sheet is as tall as Modal lets it be; the board takes what is left. */
@media (max-width: 640px) {
  .board {
    height: 92dvh;
  }

  /* The id takes the row's full width; its controls sit level with the account. */
  .target {
    grid-template-areas:
      "pos id id"
      ". account actions";
  }
}

/* Touch targets, and 16px selects so iOS Safari does not zoom the sheet. */
@media (pointer: coarse) {
  .pick,
  .check {
    min-height: 44px;
  }

  .launch,
  .check {
    row-gap: 0;
  }

  .select.account {
    height: 40px;
    font-size: var(--text-md);
  }

  .account-text {
    font-size: var(--text-sm);
    line-height: 40px;
  }

  .target-id,
  .pick-id {
    font-size: var(--text-sm);
  }

  .list-head :deep(.btn),
  .pane-head :deep(.btn),
  .target-actions :deep(.btn) {
    width: 40px;
    min-height: 40px;
  }
}
</style>
