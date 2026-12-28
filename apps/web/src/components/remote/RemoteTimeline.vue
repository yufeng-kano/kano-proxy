<script setup lang="ts">
/** The conversation column. It follows new output until the reader scrolls up. */
import { computed, nextTick, onBeforeUnmount, ref, watch } from "vue"
import MarkdownText from "@/components/remote/MarkdownText.vue"
import RemoteIcon from "@/components/remote/RemoteIcon.vue"
import RemoteIconButton from "@/components/remote/RemoteIconButton.vue"
import { useI18n } from "@/i18n"
import { groupTimeline, type ActivityStep, type ChatItem } from "@/services/remoteControl"

const props = defineProps<{
  items: ChatItem[]
  /** Moves with every change to `items`. */
  revision: number
  truncated: boolean
  /** Claude Code is running, so a tool call without a result is still going. */
  working: boolean
}>()

const { t } = useI18n()

const timelineEl = ref<HTMLElement | null>(null)
const nearBottom = ref(true)

const entries = computed(() => groupTimeline(props.items))

function scrollToBottom(): void {
  void nextTick(() => {
    const el = timelineEl.value
    if (!el) return
    el.scrollTop = el.scrollHeight
  })
}

function onTimelineScroll(): void {
  const el = timelineEl.value
  if (!el) return
  nearBottom.value = el.scrollHeight - el.scrollTop - el.clientHeight < 80
}

/** Back to the end, and following again. */
function follow(): void {
  nearBottom.value = true
  scrollToBottom()
}
defineExpose({ follow })

watch(
  () => props.revision,
  () => {
    if (nearBottom.value) scrollToBottom()
  },
)

function activityLabel(steps: readonly ActivityStep[], isLast: boolean): string {
  const tools = steps.filter((step) => step.kind === "tool")
  if (tools.length === 0) return t("remote.thinking")
  const count = tools.length
  const parts = [
    tools.every((step) => step.name === "Bash") ? t("remote.ranCommands", { count }) : t("remote.usedTools", { count }),
  ]
  const failed = tools.filter((step) => step.result?.isError).length
  if (failed > 0) parts.push(t("remote.toolsFailed", { count: failed }))
  const running = isLast && props.working ? tools.filter((step) => !step.result).length : 0
  if (running > 0) parts.push(t("remote.toolsRunning", { count: running }))
  return parts.join(", ")
}

// The terminal and the composer take height from the timeline; keep its end in view.
const resizeObserver = new ResizeObserver(() => {
  if (nearBottom.value) scrollToBottom()
})
watch(timelineEl, (el, previous) => {
  if (previous) resizeObserver.unobserve(previous)
  if (el) resizeObserver.observe(el)
})

onBeforeUnmount(() => resizeObserver.disconnect())
</script>

<template>
  <div class="timeline-frame">
    <div ref="timelineEl" class="timeline" tabindex="0" role="log" :aria-label="t('remote.conversation')" @scroll="onTimelineScroll" @toggle.capture="onTimelineScroll">
      <div class="column">
        <p v-if="truncated" class="divider">{{ t("remote.truncated") }}</p>
        <template v-for="(entry, index) in entries" :key="index">
          <div v-if="entry.kind === 'user'" class="user">
            <span class="sr-only">{{ t("remote.you") }}</span>
            <MarkdownText :text="entry.text" />
          </div>
          <MarkdownText v-else-if="entry.kind === 'text'" :text="entry.text" />
          <p v-else-if="entry.kind === 'interrupted'" class="divider">{{ t("remote.interrupted") }}</p>
          <p v-else-if="entry.kind === 'compacted'" class="divider">{{ t("remote.compacted") }}</p>
          <p v-else-if="entry.kind === 'notice'" class="notice">{{ entry.text }}</p>
          <details v-else class="activity">
            <summary>
              {{ activityLabel(entry.steps, index === entries.length - 1) }}
              <RemoteIcon class="chevron" path="M6 3.5L10.5 8 6 12.5" />
            </summary>
            <div class="steps">
              <template v-for="(step, stepIndex) in entry.steps" :key="stepIndex">
                <MarkdownText v-if="step.kind === 'thinking'" class="thinking" :text="step.text" />
                <details v-else class="step">
                  <summary>
                    <span class="step-name">{{ step.name ?? t("remote.toolResult") }}</span>
                    <span class="step-detail">{{ step.detail }}</span>
                    <span v-if="step.result?.isError" class="step-failed">{{ t("remote.toolError") }}</span>
                    <RemoteIcon class="chevron" path="M6 3.5L10.5 8 6 12.5" />
                  </summary>
                  <pre v-if="step.input">{{ step.input }}</pre>
                  <pre v-if="step.result?.text">{{ step.result.text }}</pre>
                </details>
              </template>
            </div>
          </details>
        </template>
      </div>
    </div>
    <RemoteIconButton v-if="!nearBottom" class="latest" :label="t('remote.latest')" path="M8 3v10M4 9l4 4 4-4" @click="scrollToBottom" />
  </div>
</template>

<style scoped>
.timeline-frame {
  position: relative;
  flex: 1;
  min-height: 0;
}

.timeline {
  height: 100%;
  padding: var(--space-8) var(--space-5);
  overflow-y: auto;
  overscroll-behavior: contain;
}

.timeline:focus-visible {
  outline-offset: -2px;
}

.column {
  display: flex;
  flex-direction: column;
  gap: var(--space-4);
  max-width: var(--column);
  margin: 0 auto;
  font-size: var(--text-base);
  line-height: 1.65;
}

.user {
  align-self: flex-end;
  max-width: min(85%, 600px);
  margin: var(--space-4) 0 var(--space-2);
  padding: var(--space-2) var(--space-4);
  border-radius: var(--radius-lg);
  background: var(--hover);
}

.user:first-child {
  margin-top: 0;
}

.divider {
  display: flex;
  align-items: center;
  gap: var(--space-3);
  margin: 0;
  color: var(--muted);
  font-size: var(--text-sm);
}

.divider::before,
.divider::after {
  flex: 1;
  height: 1px;
  background: var(--border);
  content: "";
}

.activity {
  min-width: 0;
  color: var(--muted);
}

.activity summary {
  display: flex;
  align-items: center;
  gap: var(--space-1);
  width: fit-content;
  max-width: 100%;
  border-radius: var(--radius-xs);
  cursor: pointer;
  list-style: none;
}

.activity summary::-webkit-details-marker {
  display: none;
}

.activity summary:hover {
  color: var(--text);
}

.activity .chevron {
  width: 14px;
  height: 14px;
  transition: transform var(--duration-fast) var(--ease);
}

.activity details[open] > summary > .chevron,
.activity[open] > summary > .chevron {
  transform: rotate(90deg);
}

.steps {
  display: flex;
  flex-direction: column;
  gap: var(--space-2);
  margin-top: var(--space-2);
  padding-left: var(--space-4);
  border-left: 1px solid var(--border-strong);
  font-size: var(--text-sm);
}

.thinking {
  color: var(--muted);
}

.step-name {
  flex-shrink: 0;
  color: var(--text-secondary);
  font-weight: var(--weight-medium);
}

.step-detail {
  min-width: 0;
  margin-left: var(--space-1);
  overflow: hidden;
  text-overflow: ellipsis;
  white-space: nowrap;
}

.step-failed {
  flex-shrink: 0;
  margin-left: var(--space-1);
  color: var(--danger);
}

.step pre {
  max-height: 320px;
  margin: var(--space-2) 0 0;
  padding: var(--space-3);
  overflow: auto;
  border-radius: var(--radius-control);
  background: var(--code-bg);
  color: var(--text-secondary);
  font-family: var(--mono);
  font-size: var(--text-xs);
  line-height: 1.5;
  white-space: pre-wrap;
  overflow-wrap: anywhere;
}

.notice {
  margin: 0;
  color: var(--muted);
  font-size: var(--text-sm);
  white-space: pre-wrap;
  overflow-wrap: anywhere;
}

.timeline-frame .latest {
  position: absolute;
  bottom: var(--space-2);
  left: 50%;
  border: 1px solid var(--border-strong);
  border-radius: var(--radius-full);
  background: var(--surface);
  transform: translateX(-50%);
}

@media (max-width: 640px) {
  .timeline {
    padding: var(--space-5) var(--space-4);
  }
}
</style>
