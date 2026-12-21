<script setup lang="ts">
/**
 * One custom endpoint another user shares with the viewer, after their own
 * endpoints in the custom section (docs/admin-ui.md § Providers page "Shared
 * endpoints").
 *
 * Read-only by construction: it takes no edit gate, because nothing on it is
 * the viewer's to change (every write answers 404), and the API never sends
 * what would locate or unlock it — no base URL, no key mask. What it shows is
 * the identity, the prefix to call, who lends it, the owner's request edits
 * as tags, and whatever bars the pool extension hands this viewer.
 */
import { computed } from "vue"
import Badge from "@/components/ui/Badge.vue"
import StatusDot from "@/components/ui/StatusDot.vue"
import UsageBar from "@/components/ui/UsageBar.vue"
import { useI18n } from "@/i18n"
import type { SharedCustomProvider } from "@/types"

const props = defineProps<{ provider: SharedCustomProvider }>()

const { t } = useI18n()

const formatLabel = computed(() =>
  props.provider.format === "anthropic"
    ? t("custom.dialog.formatAnthropic")
    : t("custom.dialog.formatOpenAI"),
)

const sharedBy = computed(() =>
  t("providers.account.shared", { owner: props.provider.share.ownerLabel }),
)

const windows = computed(() => props.provider.usage?.windows ?? [])
</script>

<template>
  <div class="endpoint">
    <div class="identity">
      <span class="name" :title="provider.name">{{ provider.name }}</span>
      <div class="tags">
        <!-- The viewer's own prefix wins every request, so this row's own
             status says nothing about where their traffic goes. Why is on
             hover, and read out after the word. -->
        <span v-if="provider.shadowed" class="unavailable" :title="t('custom.shared.shadowed')">
          <span class="dot" aria-hidden="true" />{{ t("custom.shared.unavailable") }}
          <span class="sr-only">{{ t("custom.shared.shadowed") }}</span>
        </span>
        <StatusDot v-else :status="provider.status" />
        <Badge>{{ formatLabel }}</Badge>
        <Badge v-if="provider.strip_fast_mode">{{ t("providers.edits.fastModeOn") }}</Badge>
        <Badge v-if="provider.strip_claude_code_line">{{ t("providers.edits.lineOn") }}</Badge>
        <Badge v-if="provider.force_cache_ttl_1h">{{ t("providers.edits.cacheOn") }}</Badge>
        <Badge v-if="provider.has_request_body">{{ t("providers.edits.bodyOn") }}</Badge>
        <!-- Same capped pill as a shared account row: the owner name is
             open-ended text, kept whole in the title. -->
        <Badge class="share" :title="sharedBy">
          <span class="share-owner">{{ sharedBy }}</span>
        </Badge>
      </div>
    </div>

    <!-- The same one-line strip as an own endpoint, with only the field a
         borrower can use: the prefix to call. -->
    <dl class="details">
      <div class="detail">
        <dt class="sr-only">{{ t("custom.field.modelId") }}</dt>
        <dd><code class="mono prefix">{{ `${provider.slug}/*` }}</code></dd>
      </div>
    </dl>

    <div v-if="windows.length" class="windows">
      <UsageBar v-for="(w, i) in windows" :key="i" :window="w" />
    </div>
  </div>
</template>

<style scoped>
.endpoint {
  display: flex;
  flex-direction: column;
  gap: var(--space-3);
  padding: var(--space-4) 0;
}

.endpoint + .endpoint {
  border-top: 1px solid var(--border);
}

.identity {
  display: flex;
  flex-direction: column;
  gap: var(--space-2);
  min-width: 0;
}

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

/* StatusDot's own shape, in its neutral tone: never a color alone, the word
   carries the state. */
.unavailable {
  display: inline-flex;
  align-items: center;
  gap: var(--space-2);
  font-size: var(--text-xs);
  font-weight: var(--weight-medium);
  color: var(--text-secondary);
  white-space: nowrap;
}

.unavailable .dot {
  width: 7px;
  height: 7px;
  border-radius: var(--radius-full);
  background: var(--faint);
}

.share {
  max-width: min(100%, 16rem);
  overflow: hidden;
}

.share-owner {
  min-width: 0;
  overflow: hidden;
  text-overflow: ellipsis;
  white-space: nowrap;
}

.details {
  display: flex;
  align-items: baseline;
  flex-wrap: wrap;
  gap: var(--space-2);
  margin: 0;
  min-width: 0;
}

.detail {
  display: inline-flex;
  align-items: baseline;
  min-width: 0;
}

.detail dd {
  margin: 0;
  min-width: 0;
  font-size: var(--text-xs);
}

.prefix {
  color: var(--text-secondary);
  font-weight: var(--weight-medium);
  white-space: nowrap;
}

/* The bars' columns, as on an account row: UsageBar joins them as a subgrid. */
.windows {
  display: grid;
  grid-template-columns: 78px minmax(0, 1fr) minmax(44px, auto);
  gap: var(--space-3);
}

@media (max-width: 640px) {
  .windows {
    grid-template-columns: 68px minmax(0, 1fr) minmax(40px, auto);
    column-gap: var(--space-2);
  }
}
</style>
