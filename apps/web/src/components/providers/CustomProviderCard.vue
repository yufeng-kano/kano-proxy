<script setup lang="ts">
/**
 * One user-defined endpoint inside the custom section.
 *
 * The row is identity and facts, two compact lines: the name and its tags, then
 * one horizontal metadata strip (prefix · base URL · key mask, plus a
 * non-default token-count mode). Its request-edit settings do **not** expand
 * here — they live in the endpoint's Edit dialog (docs/admin-ui.md § Providers
 * page), so the list keeps the same height whether the section's gate is open
 * or closed and reordering seven endpoints stays possible.
 *
 * Mirrors AccountCard's row shape so the two sections read as one page — the
 * section-owned `editing` gate included — but carries a static key instead of a
 * usage window: the details are the model prefix, the base URL, the token-count
 * URL when one is configured, and the key mask (never the key itself — see
 * docs/admin-ui.md § Data freshness).
 */
import { computed, ref } from "vue"
import ActionIcon from "@/components/ui/ActionIcon.vue"
import AppButton from "@/components/ui/AppButton.vue"
import Badge from "@/components/ui/Badge.vue"
import Banner from "@/components/ui/Banner.vue"
import StatusDot from "@/components/ui/StatusDot.vue"
import { useWebExtensions } from "@/extensions"
import { useI18n } from "@/i18n"
import { testCustomProvider } from "@/services/api"
import type { CustomProvider, CustomProviderTestResult } from "@/types"

const props = defineProps<{
  provider: CustomProvider
  busy?: boolean
  /** The section's gate — the row's actions render only while this is on. */
  editing?: boolean
  /**
   * Reordering controls, owned by the section: it knows the list length, so it
   * decides whether this row can move and whether ordering is offered at all.
   */
  reorderable?: boolean
  canMoveUp?: boolean
  canMoveDown?: boolean
  /** True while this row is the one being dragged — paired with a text cue, never color alone. */
  dragging?: boolean
}>()

const emit = defineEmits<{
  resume: []
  edit: []
  remove: []
  moveUp: []
  moveDown: []
  dragStart: []
  dragEnter: []
  dragEnd: []
}>()

const { t } = useI18n()

/** The line main.ts adds to the viewer's own rows, the team sharing switch (docs/extensions.md § Web shell). */
const { providerRowAccessory } = useWebExtensions()

const testing = ref(false)
const testResult = ref<CustomProviderTestResult | null>(null)
const testError = ref<string | null>(null)

const formatLabel = computed(() =>
  props.provider.format === "anthropic"
    ? t("custom.dialog.formatAnthropic")
    : t("custom.dialog.formatOpenAI"),
)

const modelPrefix = computed(() => `${props.provider.slug}/*`)

/**
 * Non-default token-count mode for OpenAI-format rows (docs/admin-ui.md §
 * Providers page): hidden on the default `estimate` (and on anthropic rows,
 * which always derive count_tokens from base_url), shown for `url` (the URL
 * itself) and `off`.
 */
const countTokensDetail = computed<{ kind: "url"; url: string } | { kind: "off" } | null>(() => {
  if (props.provider.format !== "openai") return null
  const mode =
    props.provider.count_tokens_mode ?? (props.provider.count_tokens_url ? "url" : "estimate")
  if (mode === "url" && props.provider.count_tokens_url) {
    return { kind: "url", url: props.provider.count_tokens_url }
  }
  if (mode === "off") return { kind: "off" }
  return null
})

/**
 * Headline of a finished test: the count when the endpoint reported one.
 * `models_count` is nullable rather than 0-when-absent — an endpoint that
 * answered without a list is not an endpoint with zero models — so a null
 * falls back to the uncounted form instead of claiming "0 models".
 */
const testHeadline = computed(() => {
  const result = testResult.value
  if (!result) return null
  if (!result.ok) return result.error || t("custom.test.failed")
  return result.models_count != null
    ? t("custom.test.okModels", { count: result.models_count })
    : t("custom.test.ok")
})

function clearTest() {
  if (testing.value) return
  testResult.value = null
  testError.value = null
}

/**
 * The row is only `draggable` while the pointer is on the handle. Marking the
 * whole row draggable makes selecting the base URL start a drag instead, and
 * the handle is the affordance we advertise.
 */
const dragArmed = ref(false)

function onDragStart(event: DragEvent) {
  if (!dragArmed.value) {
    event.preventDefault()
    return
  }
  // Required for Firefox to start a drag at all; the payload is unused — the
  // page tracks which row is moving.
  event.dataTransfer?.setData("text/plain", props.provider.id)
  if (event.dataTransfer) event.dataTransfer.effectAllowed = "move"
  emit("dragStart")
}

function onDragEnd() {
  dragArmed.value = false
  emit("dragEnd")
}

async function runTest() {
  testing.value = true
  testResult.value = null
  testError.value = null
  try {
    testResult.value = await testCustomProvider({ id: props.provider.id })
  } catch (e) {
    testError.value = e instanceof Error ? e.message : t("custom.test.failed")
  } finally {
    testing.value = false
  }
}
</script>

<template>
  <div
    class="endpoint"
    :class="{ 'is-dragging': dragging, 'has-handle': editing && reorderable }"
    :draggable="reorderable && dragArmed ? true : undefined"
    @dragstart="onDragStart"
    @dragenter="reorderable && emit('dragEnter')"
    @dragover.prevent
    @dragend="onDragEnd"
  >
    <!-- Decoration on top of the move buttons: the same capability lives in
         real controls below, so the handle itself is hidden from a11y. Its own
         grid column keeps the first line and the metadata strip on one left
         edge when the gate is open. -->
    <span
      v-if="editing && reorderable"
      class="handle"
      aria-hidden="true"
      @pointerdown="dragArmed = true"
      @pointerup="dragArmed = false"
    >
      <ActionIcon name="grip" />
    </span>

    <div class="endpoint-main">
      <div class="endpoint-head">
        <div class="identity">
          <span class="name" :title="provider.name">{{ provider.name }}</span>
          <div class="tags">
            <StatusDot :status="provider.status" />
            <Badge>{{ formatLabel }}</Badge>
            <Badge v-if="provider.strip_fast_mode">{{ t("providers.edits.fastModeOn") }}</Badge>
            <Badge v-if="provider.strip_claude_code_line">{{ t("providers.edits.lineOn") }}</Badge>
            <Badge v-if="provider.force_cache_ttl_1h">{{ t("providers.edits.cacheOn") }}</Badge>
            <Badge v-if="provider.request_body">{{ t("providers.edits.bodyOn") }}</Badge>
            <!-- A word, not a tint: the drag state has to survive a color-blind
                 reader and a high-contrast mode. -->
            <span v-if="dragging" class="moving">{{ t("custom.reorder.moving") }}</span>
          </div>
        </div>

        <!-- The blank space at the row's right edge, filled only while the
             section's gate is open. Three groups separated by a hairline —
             order, the endpoint's own actions, then the one destructive
             control alone at the far edge. `label` carries the endpoint name
             for the accessible name since several rows offer the same actions.
             Test keeps its word, because no glyph says "send a probe request"
             without a hover (a play triangle already means Resume here). -->
        <div v-if="editing" class="actions">
          <div v-if="reorderable" class="action-group">
            <AppButton
              icon-only
              variant="ghost"
              :label="t('custom.reorder.moveUp', { name: provider.name })"
              :disabled="busy || !canMoveUp"
              @click="emit('moveUp')"
            >
              <template #icon><ActionIcon name="arrow-up" /></template>
            </AppButton>
            <AppButton
              icon-only
              variant="ghost"
              :label="t('custom.reorder.moveDown', { name: provider.name })"
              :disabled="busy || !canMoveDown"
              @click="emit('moveDown')"
            >
              <template #icon><ActionIcon name="arrow-down" /></template>
            </AppButton>
          </div>
          <span v-if="reorderable" class="action-sep" aria-hidden="true" />

          <div class="action-group">
            <AppButton
              v-if="provider.status === 'benched'"
              icon-only
              variant="ghost"
              :label="t('custom.resumeEndpoint', { name: provider.name })"
              :disabled="busy || testing"
              @click="emit('resume')"
            >
              <template #icon><ActionIcon name="play" /></template>
            </AppButton>
            <AppButton
              :label="t('custom.testEndpoint', { name: provider.name })"
              :loading="testing"
              :disabled="busy"
              @click="runTest"
            >
              {{ t("action.test") }}
            </AppButton>
            <AppButton
              icon-only
              variant="ghost"
              :label="t('custom.editEndpoint', { name: provider.name })"
              :disabled="busy || testing"
              @click="emit('edit')"
            >
              <template #icon><ActionIcon name="edit" /></template>
            </AppButton>
          </div>

          <span class="action-sep" aria-hidden="true" />

          <div class="action-group">
            <AppButton
              icon-only
              variant="danger"
              :label="t('custom.removeEndpoint', { name: provider.name })"
              :disabled="busy || testing"
              @click="emit('remove')"
            >
              <template #icon><ActionIcon name="trash" /></template>
            </AppButton>
          </div>
        </div>
      </div>

      <!-- At rest, outside the gate, like on an account row; it needs the key
           row, which is what the accessory addresses (docs/admin-ui.md § Providers
           page). -->
      <component
        :is="providerRowAccessory"
        v-if="providerRowAccessory && provider.account_id"
        provider="custom"
        :account-id="provider.account_id"
        :label="provider.name"
      />

      <!-- One line at rest: the three values a client operator looks for. The
           labels are visually hidden — the values are a prefix, a URL and a key
           mask, and repeating their names once per row was the noise that made
           a seven-endpoint list unscannable. A non-default token-count mode
           keeps a visible label because `Off` (and a second URL) would not say
           what it is beside the base URL. -->
      <dl class="details">
        <div class="detail">
          <dt class="sr-only">{{ t("custom.field.modelId") }}</dt>
          <dd><code class="mono prefix">{{ modelPrefix }}</code></dd>
        </div>
        <div class="detail">
          <dt class="sr-only">{{ t("custom.field.endpoint") }}</dt>
          <dd>
            <code class="mono endpoint-url" :title="provider.base_url">{{ provider.base_url }}</code>
          </dd>
        </div>
        <div v-if="countTokensDetail" class="detail">
          <dt class="detail-label">{{ t("custom.field.countTokens") }}</dt>
          <dd>
            <code
              v-if="countTokensDetail.kind === 'url'"
              class="mono endpoint-url"
              :title="countTokensDetail.url"
              >{{ countTokensDetail.url }}</code
            >
            <span v-else class="off">{{ t("custom.field.countTokensOff") }}</span>
          </dd>
        </div>
        <div class="detail">
          <dt class="sr-only">{{ t("custom.field.key") }}</dt>
          <dd><code class="mono key-mask">{{ provider.key_mask ?? "—" }}</code></dd>
        </div>
      </dl>

      <Banner v-if="testResult" :tone="testResult.ok ? 'ok' : 'error'">
        <div class="result">
          <span>{{ testHeadline }}</span>
          <span v-if="testResult.sample?.length" class="result-note">
            {{ t("custom.test.sample", { models: testResult.sample.join(", ") }) }}
          </span>
          <span v-if="testResult.note" class="result-note">{{ testResult.note }}</span>
        </div>
        <template #actions>
          <AppButton size="sm" variant="ghost" :disabled="testing" @click="clearTest">
            {{ t("action.dismiss") }}
          </AppButton>
        </template>
      </Banner>
      <Banner v-if="testError" tone="error">
        {{ testError }}
        <template #actions>
          <AppButton size="sm" variant="ghost" :disabled="testing" @click="clearTest">
            {{ t("action.dismiss") }}
          </AppButton>
        </template>
      </Banner>
    </div>
  </div>
</template>

<style scoped>
.endpoint {
  display: grid;
  grid-template-columns: minmax(0, 1fr);
  padding: var(--space-4) 0;
}

/* The handle gets its own column so the name and the metadata strip share one
   left edge while the gate is open; a padded identity alone left the strip
   hanging 32px to the left of the title. */
.endpoint.has-handle {
  grid-template-columns: 20px minmax(0, 1fr);
  column-gap: var(--space-3);
}

.endpoint + .endpoint {
  border-top: 1px solid var(--border);
}

.endpoint-main {
  display: flex;
  flex-direction: column;
  gap: var(--space-3);
  min-width: 0;
}

.endpoint.has-handle .endpoint-main {
  grid-column: 2;
}

/* Grabbable, but never the only way to reorder — the move buttons carry the
   same capability for keyboard and touch. */
.handle {
  grid-column: 1;
  grid-row: 1;
  display: inline-flex;
  align-items: center;
  justify-content: center;
  width: 20px;
  height: 24px;
  margin-top: 1px;
  flex-shrink: 0;
  color: var(--muted);
  cursor: grab;
  touch-action: none;
}

.handle:hover {
  color: var(--text);
}

.handle:active {
  cursor: grabbing;
}

/* Dimmed *and* labelled: the "Moving" tag beside the name is what carries the
   state; the opacity is only there to say which row the drop will land on. */
.endpoint.is-dragging {
  opacity: 0.6;
}

.moving {
  color: var(--muted);
  font-size: var(--text-2xs);
}

.endpoint-head {
  display: flex;
  align-items: flex-start;
  justify-content: space-between;
  gap: var(--space-3);
  flex-wrap: wrap;
}

.identity {
  display: flex;
  flex-direction: column;
  gap: var(--space-2);
  min-width: 0;
  /* The basis is the wrap threshold, not spacing: it has to clear the actions
     plus the gutters at 360px, or they drop below the name. */
  flex: 1 1 160px;
}

/* The row's subject: one step above the metadata and the tags. */
.name {
  overflow: hidden;
  text-overflow: ellipsis;
  white-space: nowrap;
  font-size: var(--text-base);
  font-weight: var(--weight-semibold);
}

.tags {
  display: flex;
  align-items: center;
  gap: var(--space-2);
  flex-wrap: wrap;
}

/* Stays on the name row at every width, right-aligned — same single column of
   controls as the account rows above (docs/admin-ui.md § Providers page). */
.actions {
  display: flex;
  align-items: center;
  gap: var(--space-1);
  flex-shrink: 0;
  flex-wrap: wrap;
}

.action-group {
  display: flex;
  align-items: center;
  gap: var(--space-1);
}

/* Decorative separation between order, the endpoint's own actions and Remove;
   the gap already says they are separate, the rule says which kind of action
   each one is. */
.action-sep {
  width: 1px;
  height: 18px;
  margin: 0 var(--space-1);
  background: var(--border);
}

/* One line of facts, separated by a small dot. `min-width: 0` on the URL is
   what lets it truncate instead of forcing the strip wider than the card. */
.details {
  display: flex;
  align-items: baseline;
  flex-wrap: wrap;
  column-gap: var(--space-2);
  row-gap: var(--space-2);
  margin: 0;
  min-width: 0;
}

.detail {
  display: inline-flex;
  align-items: baseline;
  gap: var(--space-1);
  min-width: 0;
  max-width: 100%;
}

.detail + .detail::before {
  content: "";
  align-self: center;
  width: 3px;
  height: 3px;
  margin-right: var(--space-2);
  border-radius: var(--radius-full);
  background: var(--faint);
  flex-shrink: 0;
}

.detail dd {
  margin: 0;
  min-width: 0;
  font-size: var(--text-xs);
}

.detail-label {
  color: var(--muted);
  font-size: var(--text-2xs);
  white-space: nowrap;
}

.prefix {
  color: var(--text-secondary);
  font-weight: var(--weight-medium);
  white-space: nowrap;
}

.endpoint-url {
  display: block;
  max-width: 48ch;
  overflow: hidden;
  text-overflow: ellipsis;
  white-space: nowrap;
}

.key-mask {
  color: var(--muted);
  white-space: nowrap;
}

.off {
  color: var(--muted);
}

.result {
  display: grid;
  gap: var(--space-1);
  min-width: 0;
}

.result-note {
  color: var(--muted);
  font-size: var(--text-2xs);
  overflow-wrap: anywhere;
}

@media (max-width: 640px) {
  /* The handle is pointer-only, and the move buttons carry the same
     capability; keeping it would spend 32px of a 360px row. */
  .endpoint.has-handle {
    grid-template-columns: minmax(0, 1fr);
  }

  .endpoint.has-handle .endpoint-main {
    grid-column: 1;
  }

  .handle {
    display: none;
  }

  /* The actions become a full-width bar under the identity, so nothing is
     squeezed between the name and the edge. */
  .actions {
    width: 100%;
    justify-content: space-between;
  }

  /* Stacked at 360px: one fact per line, and the URL wraps rather than
     truncates — there is no hover to reveal the rest. */
  .details {
    display: grid;
    gap: var(--space-1);
  }

  .detail {
    display: flex;
  }

  .detail + .detail::before {
    display: none;
  }

  .endpoint-url {
    max-width: none;
    white-space: normal;
    overflow-wrap: anywhere;
  }
}
</style>
