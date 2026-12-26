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
import ContextUsage from "@/components/remote/ContextUsage.vue"
import DialogCard from "@/components/remote/DialogCard.vue"
import MarkdownText from "@/components/remote/MarkdownText.vue"
import SessionStatus from "@/components/remote/SessionStatus.vue"
import AppButton from "@/components/ui/AppButton.vue"
import Banner from "@/components/ui/Banner.vue"
import EmptyState from "@/components/ui/EmptyState.vue"
import ListPicker from "@/components/ui/ListPicker.vue"
import PageHeader from "@/components/ui/PageHeader.vue"
import { useI18n } from "@/i18n"
import { request } from "@/services/api"
import {
  PERMISSION_MODE_KEY,
  appendEntry,
  groupTimeline,
  newSessionFacts,
  parseDialog,
  parseEntry,
  trackEntry,
  type ActivityStep,
  type ChatItem,
} from "@/services/remoteControl"
import type { RemoteDialog, RemoteSession, RemoteSessionsResponse } from "@/types"

type Frame = {
  t?: string
  session?: RemoteSession
  transcript?: string[]
  truncated?: boolean
  terminal?: string
  text?: string
  line?: string
  status?: string
  queued?: number
  permission_mode?: string | null
  dialog?: unknown
  message?: string
}

const { t, format } = useI18n()

const sessions = ref<RemoteSession[]>([])
const loading = ref(true)
const error = ref<string | null>(null)
const selectedId = ref<string | null>(null)
const active = ref<RemoteSession | null>(null)
const statusValue = ref("starting")
const queued = ref(0)
const offline = ref(false)
const truncated = ref(false)
const timeline = ref<ChatItem[]>([])
const facts = ref(newSessionFacts())
const dialog = ref<RemoteDialog | null>(null)
const terminal = ref("")
const terminalOpen = ref(false)
/** Opened by a permission dialog rather than the user, so it closes with the dialog. */
let terminalAutoOpened = false
const terminalEl = ref<HTMLElement | null>(null)
const draft = ref("")
const socketOpen = ref(false)
const timelineEl = ref<HTMLElement | null>(null)
const nearBottom = ref(true)
const inputEl = ref<HTMLTextAreaElement | null>(null)
const search = ref("")
/** Phone only: the session list and the conversation take turns in one column. */
const listOpen = ref(false)
const listEl = ref<HTMLElement | null>(null)
const listButton = ref<HTMLElement | null>(null)

/** The part of the window an on-screen keyboard leaves visible; null while there is none. */
const keyboardView = ref<{ "--view-top": string; "--view-height": string } | null>(null)

let ws: WebSocket | null = null
let reconnectTimer: number | undefined
let reconnectAttempts = 0
let disposed = false
let toolNames = new Map<string, string>()

const visibleSessions = computed(() => {
  const query = search.value.trim().toLowerCase()
  return sessions.value.filter((item) => `${item.title}\n${item.cwd}`.toLowerCase().includes(query))
})

const entries = computed(() => groupTimeline(timeline.value))

const models = computed(() => active.value?.models ?? [])

const modelOptions = computed(() =>
  models.value.map((item) => ({
    key: item.name,
    label: item.name,
    meta: item.context_window ? t("remote.model.limit", { tokens: format.compact(item.context_window) }) : null,
  })),
)

const contextLimit = computed(() => models.value.find((item) => item.name === facts.value.model)?.context_window ?? null)

/** The footer's mode is the live one; the session file only has the last turn's. */
const permissionMode = computed(() => active.value?.permission_mode ?? facts.value.permissionMode)

const modeLabel = computed(() => {
  const mode = permissionMode.value
  if (!mode) return t("remote.mode.unknown")
  const key = PERMISSION_MODE_KEY[mode]
  return key ? t(key) : mode
})

function applyMeta(session: RemoteSession): void {
  active.value = session
  statusValue.value = session.status
  queued.value = session.queued
  const index = sessions.value.findIndex((item) => item.id === session.id)
  if (index >= 0) {
    const next = [...sessions.value]
    next[index] = session
    sessions.value = next
  }
}

async function loadSessions(): Promise<void> {
  loading.value = true
  error.value = null
  try {
    const answer = await request<RemoteSessionsResponse>("/api/remote-control/sessions")
    sessions.value = answer.sessions
    if (selectedId.value && !answer.sessions.some((item) => item.id === selectedId.value)) {
      selectSession(null)
    }
    if (!selectedId.value && answer.sessions.length > 0) {
      selectSession(answer.sessions[0].id)
    } else if (selectedId.value && !ws) {
      // Still live, but the socket gave up or is waiting to retry.
      reconnect()
    }
  } catch (cause) {
    error.value = cause instanceof Error ? cause.message : String(cause)
  } finally {
    loading.value = false
  }
}

function refresh(): void {
  void loadSessions()
}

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

function resetTranscript(lines: string[]): void {
  const items: ChatItem[] = []
  const next = newSessionFacts()
  toolNames = new Map()
  for (const line of lines) {
    const entry = parseEntry(line)
    if (!entry) continue
    appendEntry(items, entry, toolNames)
    trackEntry(next, entry)
  }
  timeline.value = items
  facts.value = next
}

function appendLine(line: string): void {
  const entry = parseEntry(line)
  if (!entry) return
  appendEntry(timeline.value, entry, toolNames)
  trackEntry(facts.value, entry)
  if (nearBottom.value) scrollToBottom()
}

function streamUrl(sessionId: string): string {
  const scheme = window.location.protocol === "https:" ? "wss:" : "ws:"
  return `${scheme}//${window.location.host}/api/remote-control/sessions/${encodeURIComponent(sessionId)}/stream`
}

function closeSocket(): void {
  if (reconnectTimer !== undefined) {
    window.clearTimeout(reconnectTimer)
    reconnectTimer = undefined
  }
  if (ws) {
    const old = ws
    ws = null
    old.onclose = null
    old.close()
  }
  socketOpen.value = false
}

function connect(): void {
  const id = selectedId.value
  if (!id || disposed) return
  closeSocket()
  const socket = new WebSocket(streamUrl(id))
  ws = socket
  socket.onopen = () => {
    if (ws !== socket) return
    socketOpen.value = true
    offline.value = false
    reconnectAttempts = 0
  }
  socket.onmessage = (event) => {
    if (ws !== socket) return
    let frame: Frame
    try {
      frame = JSON.parse(String(event.data)) as Frame
    } catch {
      return
    }
    switch (frame.t) {
      case "snapshot":
      case "reset": {
        if (frame.session) applyMeta(frame.session)
        truncated.value = frame.truncated === true
        resetTranscript(frame.transcript ?? [])
        terminal.value = frame.terminal ?? ""
        dialog.value = parseDialog(frame.dialog)
        offline.value = false
        if (nearBottom.value) scrollToBottom()
        break
      }
      case "line":
        if (typeof frame.line === "string") appendLine(frame.line)
        break
      case "terminal":
        terminal.value = frame.terminal ?? frame.text ?? ""
        break
      case "status":
        statusValue.value = frame.status ?? "starting"
        queued.value = frame.queued ?? 0
        dialog.value = parseDialog(frame.dialog)
        if (active.value) {
          applyMeta({ ...active.value, status: statusValue.value, queued: queued.value, permission_mode: frame.permission_mode ?? null })
        }
        break
      case "error":
        error.value = frame.message ?? null
        break
      case "offline":
        offline.value = true
        statusValue.value = "offline"
        if (active.value) applyMeta({ ...active.value, status: "offline" })
        socket.close()
        break
      default:
        break
    }
  }
  socket.onclose = () => {
    if (ws !== socket) return
    ws = null
    socketOpen.value = false
    if (disposed) return
    offline.value = true
    statusValue.value = "offline"
    dialog.value = null
    if (reconnectAttempts < 6) {
      reconnectAttempts += 1
      reconnectTimer = window.setTimeout(connect, 1500 * reconnectAttempts)
    }
  }
}

function selectSession(id: string | null): void {
  if (selectedId.value === id && ws) return
  selectedId.value = id
  active.value = id ? (sessions.value.find((item) => item.id === id) ?? null) : null
  statusValue.value = active.value?.status ?? "starting"
  queued.value = active.value?.queued ?? 0
  timeline.value = []
  facts.value = newSessionFacts()
  dialog.value = null
  terminal.value = ""
  truncated.value = false
  offline.value = false
  error.value = null
  terminalOpen.value = false
  terminalAutoOpened = false
  nearBottom.value = true
  reconnectAttempts = 0
  closeSocket()
  if (id) connect()
}

function reconnect(): void {
  reconnectAttempts = 0
  connect()
}

/** A phone closes the sockets of a page in the background, and the retries may have run out there. */
function onVisibilityChange(): void {
  if (document.visibilityState === "visible" && selectedId.value && !ws) reconnect()
}

/** The keyboard shrinks only the visual viewport. Pinch zoom does too, hence the scale. */
function onViewportResize(): void {
  const view = window.visualViewport
  if (!view) return
  const covered = window.innerHeight - view.height * view.scale
  keyboardView.value = covered > 120 ? { "--view-top": `${view.offsetTop}px`, "--view-height": `${view.height}px` } : null
}

function send(frame: object): boolean {
  if (!ws || ws.readyState !== WebSocket.OPEN) return false
  ws.send(JSON.stringify(frame))
  return true
}

/** Queued like any prompt: it waits for an idle, empty prompt box and never types into a dialog. */
function sendCommand(command: string): void {
  send({ t: "prompt", text: command })
}

function sendPrompt(): void {
  const text = draft.value.trim()
  if (!text || !send({ t: "prompt", text })) return
  draft.value = ""
  nearBottom.value = true
  scrollToBottom()
}

function sendKey(key: string): void {
  send({ t: "key", key })
}

/** Safari ends a composition before its Enter keydown arrives; keyCode 229 still marks it. */
function onComposerKeydown(event: KeyboardEvent): void {
  // A touch keyboard has no Shift+Enter, so its Enter is the only way to add a line.
  if (window.matchMedia("(hover: none) and (pointer: coarse)").matches) return
  if (event.key === "Enter" && !event.shiftKey && !event.isComposing && event.keyCode !== 229) {
    event.preventDefault()
    sendPrompt()
  }
}

const keyButtons = computed(() => [
  { key: "up", label: t("remote.key.up"), glyph: "M8 13V3M4 7l4-4 4 4" },
  { key: "down", label: t("remote.key.down"), glyph: "M8 3v10M4 9l4 4 4-4" },
  { key: "enter", label: t("remote.key.enter") },
  { key: "escape", label: t("remote.key.escape") },
  { key: "y", label: t("remote.key.y") },
  { key: "n", label: t("remote.key.n") },
  { key: "space", label: t("remote.key.space") },
  { key: "ctrl-c", label: t("remote.key.ctrl-c") },
])

function activityLabel(steps: readonly ActivityStep[], isLast: boolean): string {
  const tools = steps.filter((step) => step.kind === "tool")
  if (tools.length === 0) return t("remote.thinking")
  const count = tools.length
  const parts = [
    tools.every((step) => step.name === "Bash") ? t("remote.ranCommands", { count }) : t("remote.usedTools", { count }),
  ]
  const failed = tools.filter((step) => step.result?.isError).length
  if (failed > 0) parts.push(t("remote.toolsFailed", { count: failed }))
  const running = isLast && statusValue.value === "working" ? tools.filter((step) => !step.result).length : 0
  if (running > 0) parts.push(t("remote.toolsRunning", { count: running }))
  return parts.join(", ")
}

function toggleTerminal(): void {
  terminalOpen.value = !terminalOpen.value
  terminalAutoOpened = false
}

function pickSession(id: string): void {
  selectSession(id)
  listOpen.value = false
  void nextTick(() => listButton.value?.focus())
}

function openList(): void {
  listOpen.value = true
  void nextTick(() => listEl.value?.querySelector<HTMLElement>("[aria-current]")?.focus())
}

function timeLabel(ms: number): string {
  return format.timestamp(new Date(ms).toISOString())
}

// A dialog the page cannot offer as rows is answered in the terminal, so it brings that up.
// A moment's grace: a dialog is first seen half drawn.
const needsTerminal = computed(() => statusValue.value === "attention" && dialog.value === null)
/** Nothing but an answer gets through now, so a phone gives the composer's room to it. */
const answering = computed(() => dialog.value !== null || (needsTerminal.value && terminalOpen.value))
let terminalTimer: number | undefined
watch([selectedId, needsTerminal], () => {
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

// The dialog sits at the foot of the screen: open there and follow it, unless
// the user has scrolled up to read. Runs before the DOM update, so the element
// still has the height the user was looking at.
watch([terminalOpen, terminal], () => {
  const el = terminalEl.value
  if (el && el.scrollHeight - el.scrollTop - el.clientHeight > 40) return
  void nextTick(() => terminalEl.value?.scrollTo({ top: terminalEl.value.scrollHeight }))
})

// The composer grows with its text; CSS caps it.
watch(draft, () => {
  void nextTick(() => {
    const el = inputEl.value
    if (!el) return
    el.style.height = "auto"
    el.style.height = `${el.scrollHeight}px`
  })
})

// The terminal and the composer take height from the timeline; keep its end in view.
const resizeObserver = new ResizeObserver(() => {
  if (nearBottom.value) scrollToBottom()
})
watch(timelineEl, (el, previous) => {
  if (previous) resizeObserver.unobserve(previous)
  if (el) resizeObserver.observe(el)
})

onMounted(() => {
  void loadSessions()
  document.addEventListener("visibilitychange", onVisibilityChange)
  window.visualViewport?.addEventListener("resize", onViewportResize)
  window.visualViewport?.addEventListener("scroll", onViewportResize)
})

onBeforeUnmount(() => {
  disposed = true
  window.clearTimeout(terminalTimer)
  resizeObserver.disconnect()
  document.removeEventListener("visibilitychange", onVisibilityChange)
  window.visualViewport?.removeEventListener("resize", onViewportResize)
  window.visualViewport?.removeEventListener("scroll", onViewportResize)
  closeSocket()
})
</script>

<template>
  <div class="remote-page" :class="{ 'list-open': listOpen || !selectedId, keyboard: keyboardView }" :style="keyboardView ?? undefined">
    <aside class="rail" :aria-label="t('remote.sessions')">
      <PageHeader :title="t('nav.remoteControl')" :refreshing="loading" @refresh="refresh" />
      <label v-if="sessions.length > 0" class="search">
        <svg class="icon" viewBox="0 0 16 16" aria-hidden="true"><circle cx="7" cy="7" r="4.5" /><path d="M10.5 10.5L14 14" /></svg>
        <input v-model="search" type="search" :placeholder="t('remote.search')" :aria-label="t('remote.search')" />
      </label>
      <EmptyState v-if="!loading && visibleSessions.length === 0" :title="sessions.length ? t('remote.noMatch') : t('remote.empty')" compact />
      <ul ref="listEl" class="session-list">
        <li v-for="session in visibleSessions" :key="session.id">
          <button
            type="button"
            class="session"
            :aria-current="session.id === selectedId ? 'true' : undefined"
            :title="session.cwd"
            @click="pickSession(session.id)"
          >
            <span class="session-row">
              <span class="session-title">{{ session.title }}</span>
              <SessionStatus :status="session.status" />
            </span>
            <span class="session-time">{{ timeLabel(session.updated_at) }}</span>
          </button>
        </li>
      </ul>
    </aside>

    <section class="conversation" :aria-label="active?.title ?? t('remote.conversation')">
      <Banner v-if="error" tone="error" class="page-alert">{{ error }}</Banner>
      <EmptyState v-if="!selectedId && sessions.length > 0" :title="t('remote.select')" />
      <template v-if="selectedId">
        <header class="bar">
          <button ref="listButton" type="button" class="icon-button list-button" :aria-label="t('remote.sessions')" :title="t('remote.sessions')" @click="openList">
            <svg class="icon" viewBox="0 0 16 16" aria-hidden="true"><path d="M10 3L5 8l5 5" /></svg>
          </button>
          <h2 class="bar-title">{{ active?.title }}</h2>
          <span class="bar-cwd" :title="active?.cwd">{{ active?.cwd }}</span>
          <button
            type="button"
            class="icon-button terminal-button"
            :aria-label="terminalOpen ? t('remote.terminalHide') : t('remote.terminalShow')"
            :title="terminalOpen ? t('remote.terminalHide') : t('remote.terminalShow')"
            :aria-expanded="terminalOpen"
            aria-controls="remote-terminal"
            @click="toggleTerminal"
          >
            <svg class="icon" viewBox="0 0 16 16" aria-hidden="true"><path d="M3 4l4 4-4 4M8.5 12H13" /></svg>
          </button>
        </header>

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
                    <svg class="icon chevron" viewBox="0 0 16 16" aria-hidden="true"><path d="M6 3.5L10.5 8 6 12.5" /></svg>
                  </summary>
                  <div class="steps">
                    <template v-for="(step, stepIndex) in entry.steps" :key="stepIndex">
                      <MarkdownText v-if="step.kind === 'thinking'" class="thinking" :text="step.text" />
                      <details v-else class="step">
                        <summary>
                          <span class="step-name">{{ step.name ?? t("remote.toolResult") }}</span>
                          <span class="step-detail">{{ step.detail }}</span>
                          <span v-if="step.result?.isError" class="step-failed">{{ t("remote.toolError") }}</span>
                          <svg class="icon chevron" viewBox="0 0 16 16" aria-hidden="true"><path d="M6 3.5L10.5 8 6 12.5" /></svg>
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
          <button v-if="!nearBottom" type="button" class="icon-button latest" :aria-label="t('remote.latest')" :title="t('remote.latest')" @click="scrollToBottom">
            <svg class="icon" viewBox="0 0 16 16" aria-hidden="true"><path d="M8 3v10M4 9l4 4 4-4" /></svg>
          </button>
        </div>

        <div class="dock" :class="{ answering }">
          <p v-if="offline" class="offline-line">
            <span role="status">{{ t("remote.offline") }}</span>
            <AppButton variant="ghost" size="sm" @click="reconnect">{{ t("remote.reconnect") }}</AppButton>
          </p>

          <section v-if="terminalOpen" id="remote-terminal" class="terminal" :aria-label="t('remote.terminal')">
            <div class="terminal-head">
              <span>{{ needsTerminal ? t("remote.permission") : t("remote.terminal") }}</span>
              <button type="button" class="icon-button" :aria-label="t('remote.terminalHide')" :title="t('remote.terminalHide')" @click="toggleTerminal">
                <svg class="icon" viewBox="0 0 16 16" aria-hidden="true"><path d="M3.5 6L8 10.5 12.5 6" /></svg>
              </button>
            </div>
            <pre ref="terminalEl" class="terminal-screen" tabindex="0" :aria-label="t('remote.terminal')">{{ terminal.trimEnd() }}</pre>
            <div class="terminal-keys" role="group" :aria-label="t('remote.terminalKeys')">
              <button
                v-for="button in keyButtons"
                :key="button.key"
                type="button"
                class="key"
                :disabled="!socketOpen"
                :aria-label="button.glyph ? button.label : undefined"
                :title="button.glyph ? button.label : undefined"
                @click="sendKey(button.key)"
              >
                <svg v-if="button.glyph" class="icon" viewBox="0 0 16 16" aria-hidden="true"><path :d="button.glyph" /></svg>
                <template v-else>{{ button.label }}</template>
              </button>
            </div>
          </section>

          <DialogCard
            v-if="dialog"
            :dialog="dialog"
            :disabled="!socketOpen"
            @choose="(option) => send({ t: 'answer', dialog: dialog?.id, option })"
            @cancel="sendKey('escape')"
          />

          <form class="composer" :class="{ disabled: !socketOpen }" @submit.prevent="sendPrompt">
            <textarea
              ref="inputEl"
              v-model="draft"
              rows="1"
              :placeholder="t('remote.placeholder')"
              :aria-label="t('remote.placeholder')"
              :disabled="!socketOpen"
              @keydown="onComposerKeydown"
            />
            <button v-if="statusValue === 'working'" type="button" class="icon-button" :disabled="!socketOpen" :aria-label="t('remote.interrupt')" :title="t('remote.interrupt')" @click="sendKey('ctrl-c')">
              <svg class="icon" viewBox="0 0 16 16" aria-hidden="true"><rect x="4" y="4" width="8" height="8" rx="1.5" fill="currentColor" /></svg>
            </button>
            <button type="submit" class="icon-button send" :disabled="!socketOpen || !draft.trim()" :aria-label="t('remote.send')" :title="t('remote.send')">
              <svg class="icon" viewBox="0 0 16 16" aria-hidden="true"><path d="M8 13V3M4 7l4-4 4 4" /></svg>
            </button>
          </form>

          <div class="status-line">
            <SessionStatus :status="statusValue" labelled />
            <!-- In a dialog Shift+Tab can approve the request, so it is not offered there. -->
            <button
              type="button"
              class="mode"
              :disabled="!socketOpen || statusValue === 'attention'"
              :aria-label="`${modeLabel}. ${t('remote.mode.next')}`"
              :title="t('remote.mode.next')"
              @click="sendKey('shift-tab')"
            >
              {{ modeLabel }}
              <svg class="icon" viewBox="0 0 16 16" aria-hidden="true"><path d="M3 6.5h9.5L10 4M13 9.5H3.5L6 12" /></svg>
            </button>
            <span v-if="queued > 0">{{ t("remote.queued", { count: queued }) }}</span>
            <span class="tools">
              <ListPicker
                v-if="modelOptions.length > 0"
                quiet
                align="end"
                :options="modelOptions"
                :model-value="facts.model ?? ''"
                :placeholder="facts.model ?? t('remote.model')"
                :label="t('remote.model')"
                :disabled="!socketOpen"
                @update:model-value="(name) => sendCommand(`/model ${name}`)"
              >
                <template #header><p class="picker-note">{{ t("remote.model.saved") }}</p></template>
              </ListPicker>
              <span v-else-if="facts.model" class="model" :title="facts.model">{{ facts.model }}</span>
              <ContextUsage :facts="facts" :limit="contextLimit" :partial="truncated" :disabled="!socketOpen" @compact="sendCommand('/compact')" />
            </span>
          </div>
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

/* An on-screen keyboard covers the window instead of resizing it, so the page takes what is left. */
.remote-page.keyboard {
  height: calc(var(--view-height) - var(--page-chrome, 0px));
}

.icon {
  width: 16px;
  height: 16px;
  flex-shrink: 0;
  fill: none;
  stroke: currentColor;
  stroke-width: 1.5;
  stroke-linecap: round;
  stroke-linejoin: round;
}

.icon-button {
  display: grid;
  place-items: center;
  width: 32px;
  height: 32px;
  flex-shrink: 0;
  padding: 0;
  border: 0;
  border-radius: var(--radius-control);
  background: transparent;
  color: var(--text-secondary);
  cursor: pointer;
  transition:
    background var(--duration-fast) var(--ease),
    color var(--duration-fast) var(--ease);
}

.icon-button:hover:not(:disabled) {
  background: var(--hover);
  color: var(--text);
}

.icon-button:disabled {
  color: var(--faint);
  cursor: default;
}

/* --- Session list -------------------------------------------------------- */

.rail {
  display: flex;
  flex-direction: column;
  min-width: 0;
  min-height: 0;
  border-right: 1px solid var(--border);
  background: var(--surface-2);
}

/* The shared header, seated in the rail: no wash, no rule, no gutter to cancel. */
.rail > .page-header {
  position: static;
  margin: 0;
  padding: var(--space-3) var(--space-4) 0;
  border-bottom: 0;
  background: transparent;
  backdrop-filter: none;
  -webkit-backdrop-filter: none;
}

.search {
  display: flex;
  align-items: center;
  gap: var(--space-2);
  height: 34px;
  margin: 0 var(--space-2) var(--space-2);
  padding: 0 var(--space-2);
  border-radius: var(--radius-control);
  color: var(--muted);
}

.search:hover,
.search:focus-within {
  background: var(--hover);
}

.search:focus-within {
  outline: 2px solid var(--ring-border);
}

.search input {
  flex: 1;
  min-width: 0;
  padding: 0;
  border: 0;
  background: transparent;
  color: var(--text);
  font-size: var(--text-sm);
  outline: none;
  appearance: none;
}

.search input::placeholder,
.composer textarea::placeholder {
  color: var(--faint);
  opacity: 1;
}

.session-list {
  display: flex;
  flex-direction: column;
  gap: 2px;
  flex: 1;
  min-height: 0;
  margin: 0;
  padding: 0 var(--space-2) calc(var(--space-2) + env(safe-area-inset-bottom, 0px));
  overflow-y: auto;
  overscroll-behavior: contain;
  list-style: none;
}

.session {
  display: block;
  width: 100%;
  padding: 6px var(--space-2);
  border: 0;
  border-radius: var(--radius-control);
  background: transparent;
  color: var(--text-secondary);
  text-align: left;
  cursor: pointer;
  transition: background var(--duration-fast) var(--ease);
}

.session:hover {
  background: color-mix(in srgb, var(--hover) 60%, transparent);
}

.session[aria-current] {
  background: var(--hover);
  color: var(--text);
}

.session-row {
  display: flex;
  align-items: center;
  justify-content: space-between;
  gap: var(--space-2);
}

.session-title {
  overflow: hidden;
  text-overflow: ellipsis;
  white-space: nowrap;
  font-size: var(--text-sm);
}

.session[aria-current] .session-title {
  font-weight: var(--weight-medium);
}

.session-time {
  color: var(--muted);
  font-size: var(--text-xs);
  font-variant-numeric: tabular-nums;
}

/* --- Conversation -------------------------------------------------------- */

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

.list-button {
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

.terminal-button {
  margin-right: calc(var(--space-2) * -1);
  margin-left: auto;
}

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

.chevron {
  width: 14px;
  height: 14px;
  transition: transform var(--duration-fast) var(--ease);
}

details[open] > summary > .chevron {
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

.latest {
  position: absolute;
  bottom: var(--space-2);
  left: 50%;
  border: 1px solid var(--border-strong);
  border-radius: var(--radius-full);
  background: var(--surface);
  transform: translateX(-50%);
}

/* --- Dock: terminal, composer, status line -------------------------------- */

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

.composer {
  display: flex;
  align-items: flex-end;
  gap: var(--space-1);
  padding: 6px;
  border: 1px solid var(--border-strong);
  border-radius: var(--radius-lg);
  background: var(--surface);
  box-shadow: var(--shadow);
  transition: border-color var(--duration-fast) var(--ease);
}

.composer:focus-within {
  border-color: var(--ring-border);
}

.composer.disabled {
  background: transparent;
  box-shadow: none;
}

.composer textarea {
  flex: 1;
  min-width: 0;
  max-height: 200px;
  padding: 6px var(--space-1);
  border: 0;
  background: transparent;
  color: var(--text);
  font-size: var(--text-base);
  line-height: 20px;
  resize: none;
  /* The composer's own border is the focus indicator. */
  outline: none;
}

.send:not(:disabled),
.send:hover:not(:disabled) {
  background: var(--accent);
  color: var(--accent-fg);
}

.send:hover:not(:disabled) {
  background: var(--accent-hover);
}

.status-line {
  display: flex;
  flex-wrap: wrap;
  align-items: center;
  gap: 0 var(--space-3);
  min-height: 28px;
  padding: 0 0 0 var(--space-2);
  color: var(--muted);
  font-size: var(--text-xs);
  white-space: nowrap;
}

.mode {
  display: inline-flex;
  align-items: center;
  gap: var(--space-1);
  height: 28px;
  padding: 0 var(--space-2);
  border: 0;
  border-radius: var(--radius-control);
  background: transparent;
  color: var(--text-secondary);
  font: inherit;
  font-size: var(--text-xs);
  cursor: pointer;
  transition: background var(--duration-fast) var(--ease);
}

.mode:hover:not(:disabled) {
  background: var(--hover);
  color: var(--text);
}

.mode:disabled {
  color: var(--faint);
  cursor: default;
}

.mode .icon {
  width: 14px;
  height: 14px;
}

.tools {
  display: flex;
  align-items: center;
  min-width: 0;
  margin-left: auto;
}

.picker-note {
  margin: 0;
  padding: var(--space-1);
  color: var(--muted);
  font-size: var(--text-xs);
}

.notice {
  margin: 0;
  color: var(--muted);
  font-size: var(--text-sm);
  white-space: pre-wrap;
  overflow-wrap: anywhere;
}

.model {
  min-width: 0;
  overflow: hidden;
  color: var(--text-secondary);
  text-overflow: ellipsis;
}

.terminal {
  overflow: hidden;
  border: 1px solid var(--border-strong);
  border-radius: var(--radius-lg);
  background: var(--code-bg);
  color: var(--text);
}

.terminal-head {
  display: flex;
  align-items: center;
  justify-content: space-between;
  padding: var(--space-1) var(--space-1) 0 var(--space-4);
  color: var(--muted);
  font-size: var(--text-xs);
  font-weight: var(--weight-medium);
}

.terminal .icon-button:hover {
  background: var(--border);
}

.terminal-screen {
  max-height: min(260px, 32dvh);
  margin: 0;
  padding: var(--space-1) var(--space-4) var(--space-3);
  overflow: auto;
  overscroll-behavior: contain;
  font-family: var(--mono);
  font-size: var(--text-2xs);
  line-height: 1.4;
  scrollbar-color: var(--muted) transparent;
}

.terminal-screen:focus-visible {
  outline-offset: -2px;
}

.terminal-keys {
  display: flex;
  flex-wrap: wrap;
  gap: 6px;
  padding: var(--space-2) var(--space-3);
  border-top: 1px solid var(--border-strong);
}

.key {
  display: grid;
  place-items: center;
  min-width: 32px;
  height: 28px;
  padding: 0 var(--space-2);
  border: 1px solid var(--border-strong);
  border-radius: var(--radius-sm);
  background: transparent;
  color: var(--text);
  font-family: var(--mono);
  font-size: var(--text-xs);
  cursor: pointer;
  transition: background var(--duration-fast) var(--ease);
}

.key:hover:not(:disabled) {
  background: var(--border);
}

.key:disabled {
  color: var(--muted);
  opacity: 0.6;
  cursor: default;
}

.key .icon {
  width: 14px;
  height: 14px;
}

/* --- Responsive ----------------------------------------------------------- */

/* Two columns stop fitting: the list and the conversation take turns. */
@media (max-width: 860px) {
  .remote-page {
    grid-template-columns: minmax(0, 1fr);
  }

  .rail {
    border-right: 0;
  }

  .remote-page:not(.list-open) > .rail,
  .remote-page.list-open > .conversation {
    display: none;
  }

  .list-button {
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

  .status-line {
    gap: 0 var(--space-1);
  }

  /* A long model name is cut to stay on the row; only a row too full for that wraps. */
  .tools {
    flex: 1 1 140px;
    justify-content: flex-end;
  }

  /* The composer, the dialog or the offline line already says these; the glyph is enough. */
  .status-line > :is(.ready, .working, .attention, .offline) :deep(span:last-child) {
    position: absolute;
    width: 1px;
    height: 1px;
    overflow: hidden;
    clip-path: inset(50%);
  }

  .terminal-keys {
    display: grid;
    grid-template-columns: repeat(4, 1fr);
  }

  /* Focusing the composer also scrolls the window under the keyboard; fixed follows it. */
  .remote-page.keyboard {
    position: fixed;
    top: var(--view-top);
    right: 0;
    left: 0;
    z-index: 30;
    height: var(--view-height);
    margin: 0;
    background: var(--surface);
  }

  .keyboard .dock {
    padding-bottom: var(--space-2);
  }
}

@media (max-width: 640px) {
  .timeline {
    padding: var(--space-5) var(--space-4);
  }

  .dock {
    padding-inline: var(--space-3);
  }
}

@media (pointer: coarse) {
  .icon-button {
    width: 40px;
    height: 40px;
  }

  .key {
    min-width: 40px;
    height: 40px;
  }

  .mode {
    height: 40px;
  }

  .search {
    height: 40px;
  }

  /* 16px so iOS Safari does not zoom the page on focus. */
  .search input,
  .composer textarea {
    font-size: var(--text-md);
  }

  .composer textarea {
    padding-block: 10px;
  }
}
</style>
