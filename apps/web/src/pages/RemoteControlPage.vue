<script setup lang="ts">
/**
 * Remote Control (docs/remote-control.md): the signed-in user's live
 * `agent launch claude-code --remote-control` sessions. The transcript is
 * rendered from the raw session JSONL, while prompts and terminal keys travel
 * over the session's server relay to the local PTY.
 *
 * It follows Claude Desktop's conversation layout, in the app's own colors.
 */
import { computed, nextTick, onBeforeUnmount, onMounted, ref, watch } from "vue"
import DialogCard from "@/components/remote/DialogCard.vue"
import PromptComposer from "@/components/remote/PromptComposer.vue"
import RemoteIconButton from "@/components/remote/RemoteIconButton.vue"
import RemoteTimeline from "@/components/remote/RemoteTimeline.vue"
import SessionRail from "@/components/remote/SessionRail.vue"
import SessionStatusLine from "@/components/remote/SessionStatusLine.vue"
import TerminalPanel from "@/components/remote/TerminalPanel.vue"
import AppButton from "@/components/ui/AppButton.vue"
import Banner from "@/components/ui/Banner.vue"
import EmptyState from "@/components/ui/EmptyState.vue"
import { useRemoteSession } from "@/composables/useRemoteSession"
import { useI18n } from "@/i18n"
import { useBackView } from "@/services/backLayers"

const { t } = useI18n()

const {
  sessions,
  loading,
  error,
  selectedId,
  opening,
  active,
  statusValue,
  queued,
  offline,
  truncated,
  timeline,
  revision,
  facts,
  dialog,
  terminal,
  socketOpen,
  loadSessions,
  selectSession,
  reconnect,
  send,
} = useRemoteSession()

const terminalOpen = ref(false)
/** Opened by a permission dialog rather than the user, so it closes with the dialog. */
let terminalAutoOpened = false
/** Kept here so that it outlives the conversation it was typed under. */
const draft = ref("")
const timelineView = ref<InstanceType<typeof RemoteTimeline> | null>(null)
/** Phone only: the session list and the conversation take turns in one column. */
const listOpen = ref(false)
const rail = ref<InstanceType<typeof SessionRail> | null>(null)
const listButton = ref<InstanceType<typeof RemoteIconButton> | null>(null)

/** The part of the window an on-screen keyboard leaves visible; null while there is none. */
const keyboardView = ref<{ "--view-top": string; "--view-height": string } | null>(null)

/** The keyboard shrinks only the visual viewport. Pinch zoom does too, hence the scale. */
function onViewportResize(): void {
  const view = window.visualViewport
  if (!view) return
  const covered = document.documentElement.clientHeight - view.height * view.scale
  keyboardView.value = covered > 120 ? { "--view-top": `${view.offsetTop}px`, "--view-height": `${view.height}px` } : null
}

/** Queued like any prompt: it waits for an idle, empty prompt box and never types into a dialog. */
function sendCommand(command: string): void {
  send({ t: "prompt", text: command })
}

function sendPrompt(): void {
  const text = draft.value.trim()
  if (!text || !send({ t: "prompt", text })) return
  draft.value = ""
  timelineView.value?.follow()
}

function sendKey(key: string): void {
  send({ t: "key", key })
}

function toggleTerminal(): void {
  terminalOpen.value = !terminalOpen.value
  terminalAutoOpened = false
}

function pickSession(id: string): void {
  selectSession(id)
  listOpen.value = false
  void nextTick(() => listButton.value?.$el.focus())
}

function openList(): void {
  listOpen.value = true
  void nextTick(() => rail.value?.focusCurrent())
}
useBackView(() => selectedId.value !== null && !listOpen.value, openList, "(max-width: 860px)")

// A dialog the page cannot offer as rows is answered in the terminal, so it brings that up.
// A moment's grace: a dialog is first seen half drawn.
const needsTerminal = computed(() => statusValue.value === "attention" && dialog.value === null)
/** Nothing but an answer gets through now, so a phone gives the composer's room to it. */
const answering = computed(() => dialog.value !== null || (needsTerminal.value && terminalOpen.value))
let terminalTimer: number | undefined
watch(opening, () => {
  terminalOpen.value = false
  terminalAutoOpened = false
})
watch([opening, needsTerminal], () => {
  window.clearTimeout(terminalTimer)
  if (needsTerminal.value) {
    terminalTimer = window.setTimeout(() => {
      if (!terminalOpen.value) terminalAutoOpened = true
      terminalOpen.value = true
    }, 400)
  } else if (terminalAutoOpened) {
    terminalOpen.value = false
    terminalAutoOpened = false
  }
})

onMounted(() => {
  window.visualViewport?.addEventListener("resize", onViewportResize)
  window.visualViewport?.addEventListener("scroll", onViewportResize)
})

onBeforeUnmount(() => {
  window.clearTimeout(terminalTimer)
  window.visualViewport?.removeEventListener("resize", onViewportResize)
  window.visualViewport?.removeEventListener("scroll", onViewportResize)
})
</script>

<template>
  <div class="remote-page" :class="{ 'list-open': listOpen || !selectedId, keyboard: keyboardView }" :style="keyboardView ?? undefined">
    <SessionRail ref="rail" class="rail" :sessions="sessions" :selected-id="selectedId" :loading="loading" @refresh="loadSessions" @pick="pickSession" />

    <section class="conversation" :aria-label="active?.title ?? t('remote.conversation')">
      <Banner v-if="error" tone="error" class="page-alert">{{ error }}</Banner>
      <EmptyState v-if="!selectedId && sessions.length > 0" :title="t('remote.select')" />
      <template v-if="selectedId">
        <header class="bar">
          <RemoteIconButton ref="listButton" class="list-button" :label="t('remote.sessions')" path="M10 3L5 8l5 5" @click="openList" />
          <h2 class="bar-title">{{ active?.title }}</h2>
          <span class="bar-cwd" :title="active?.cwd">{{ active?.cwd }}</span>
          <RemoteIconButton
            class="terminal-button"
            :label="terminalOpen ? t('remote.terminalHide') : t('remote.terminalShow')"
            :aria-expanded="terminalOpen"
            aria-controls="remote-terminal"
            path="M3 4l4 4-4 4M8.5 12H13"
            @click="toggleTerminal"
          />
        </header>

        <RemoteTimeline
          ref="timelineView"
          :key="opening"
          :items="timeline"
          :revision="revision"
          :truncated="truncated"
          :working="statusValue === 'working'"
        />

        <div class="dock" :class="{ answering }">
          <p v-if="offline" class="offline-line">
            <span role="status">{{ t("remote.offline") }}</span>
            <AppButton variant="ghost" size="sm" @click="reconnect">{{ t("remote.reconnect") }}</AppButton>
          </p>

          <TerminalPanel
            v-if="terminalOpen"
            id="remote-terminal"
            :screen="terminal"
            :disabled="!socketOpen"
            :answering="needsTerminal"
            @key="sendKey"
            @hide="toggleTerminal"
          />

          <DialogCard
            v-if="dialog"
            :dialog="dialog"
            :disabled="!socketOpen"
            @choose="(option) => send({ t: 'answer', dialog: dialog?.id, option })"
            @cancel="sendKey('escape')"
          />

          <PromptComposer
            v-model="draft"
            class="composer"
            :disabled="!socketOpen"
            :working="statusValue === 'working'"
            :on-screen-keyboard="!!keyboardView"
            @send="sendPrompt"
            @interrupt="sendKey('ctrl-c')"
          />

          <SessionStatusLine
            class="status-line"
            :session="active"
            :status="statusValue"
            :queued="queued"
            :facts="facts"
            :truncated="truncated"
            :disabled="!socketOpen"
            @next-mode="sendKey('shift-tab')"
            @command="sendCommand"
          />
        </div>
      </template>
    </section>
  </div>
</template>

<style scoped>
/* The region never scrolls on this page, so it gives back its scrollbar gutter and width cap:
   the panes have to reach both edges. */
:global(#content:has(.remote-page)) {
  background: var(--surface);
  scrollbar-gutter: auto;
}

:global(#content:has(.remote-page) > .content-inner) {
  max-width: none;
}

/* Fills the region edge to edge by cancelling the shell's own padding, as the
   Groups page does; the panes scroll, the page never does. */
.remote-page {
  --rail-width: 272px;
  --column: 760px;
  /* Code and the terminal sit one step below the conversation's surface. */
  --code-bg: var(--bg);

  display: grid;
  grid-template-columns: var(--rail-width) minmax(0, 1fr);
  height: calc(100dvh - var(--page-chrome, 0px));
  margin: calc(var(--page-top) * -1) calc(var(--page-gutter) * -1) calc(var(--page-bottom) * -1);
}

/* An on-screen keyboard covers the window instead of resizing it, and focusing the composer
   scrolls the window under it, so the page takes what is left and follows that scroll. */
.remote-page.keyboard {
  position: relative;
  top: var(--view-top);
  height: calc(var(--view-height) - var(--page-chrome, 0px));
}

.conversation {
  display: flex;
  flex-direction: column;
  min-width: 0;
  min-height: 0;
}

.page-alert {
  flex-shrink: 0;
  margin: var(--space-3) var(--space-4) 0;
}

.bar {
  display: flex;
  align-items: center;
  gap: var(--space-3);
  flex-shrink: 0;
  height: 46px;
  padding: 0 var(--space-4);
  border-bottom: 1px solid var(--border);
}

.bar .list-button {
  display: none;
  margin-left: calc(var(--space-2) * -1);
}

.bar-title,
.bar-cwd {
  overflow: hidden;
  text-overflow: ellipsis;
  white-space: nowrap;
}

.bar-title {
  flex-shrink: 0;
  max-width: 60%;
  margin: 0;
  font-size: var(--text-sm);
  font-weight: var(--weight-medium);
}

.bar-cwd {
  min-width: 0;
  color: var(--muted);
  font-size: var(--text-xs);
}

.bar .terminal-button {
  margin-right: calc(var(--space-2) * -1);
  margin-left: auto;
}

.dock {
  display: flex;
  flex-direction: column;
  gap: var(--space-2);
  flex-shrink: 0;
  width: 100%;
  max-width: calc(var(--column) + var(--space-5) * 2);
  margin: 0 auto;
  padding: 0 var(--space-5) calc(var(--space-3) + env(safe-area-inset-bottom, 0px));
}

.offline-line {
  display: flex;
  align-items: center;
  justify-content: center;
  gap: var(--space-2);
  margin: 0;
  color: var(--muted);
  font-size: var(--text-sm);
}

/* Two columns stop fitting: the list and the conversation take turns. */
@media (max-width: 860px) {
  .remote-page {
    grid-template-columns: minmax(0, 1fr);
  }

  .remote-page:not(.list-open) > .rail,
  .remote-page.list-open > .conversation {
    display: none;
  }

  .bar .list-button {
    display: grid;
  }

  /* An open conversation is the whole screen; the list keeps the shell's bar and its menu. */
  :global(.shell:has(.remote-page:not(.list-open)) .mobile-bar) {
    display: none;
  }

  :global(#content:has(.remote-page:not(.list-open)) > .content-inner) {
    --page-chrome: 0px;
  }

  .bar {
    gap: var(--space-1);
  }

  .bar-title {
    flex-shrink: 1;
    max-width: none;
    font-size: var(--text-base);
  }

  .bar-cwd,
  .answering > .composer,
  .answering > .status-line,
  .keyboard .status-line {
    display: none;
  }

  .keyboard .dock {
    padding-bottom: var(--space-2);
  }
}

@media (max-width: 640px) {
  .dock {
    padding-inline: var(--space-3);
  }
}
</style>
