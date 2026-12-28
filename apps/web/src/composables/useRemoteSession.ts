/**
 * The Remote Control page's data (docs/remote-control.md): the signed-in user's
 * live sessions, and the open one followed over its server relay. The page
 * renders what this holds and sends frames through `send`.
 */
import { onBeforeUnmount, onMounted, ref } from "vue"
import { request } from "@/services/api"
import {
  appendEntry,
  newSessionFacts,
  parseDialog,
  parseEntry,
  trackEntry,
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

export function useRemoteSession() {
  const sessions = ref<RemoteSession[]>([])
  const loading = ref(true)
  const error = ref<string | null>(null)
  const selectedId = ref<string | null>(null)
  /** Moves each time a session is opened or closed: what a view keeps for one session ends there. */
  const opening = ref(0)
  const active = ref<RemoteSession | null>(null)
  const statusValue = ref("starting")
  const queued = ref(0)
  const offline = ref(false)
  const truncated = ref(false)
  const timeline = ref<ChatItem[]>([])
  /** Moves with every transcript change, so a view can follow it without a deep watch. */
  const revision = ref(0)
  const facts = ref(newSessionFacts())
  const dialog = ref<RemoteDialog | null>(null)
  const terminal = ref("")
  const socketOpen = ref(false)

  let ws: WebSocket | null = null
  let reconnectTimer: number | undefined
  let reconnectAttempts = 0
  let disposed = false
  let toolNames = new Map<string, string>()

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
    revision.value += 1
  }

  function appendLine(line: string): void {
    const entry = parseEntry(line)
    if (!entry) return
    appendEntry(timeline.value, entry, toolNames)
    trackEntry(facts.value, entry)
    revision.value += 1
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
    opening.value += 1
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

  function send(frame: object): boolean {
    if (!ws || ws.readyState !== WebSocket.OPEN) return false
    ws.send(JSON.stringify(frame))
    return true
  }

  onMounted(() => {
    void loadSessions()
    document.addEventListener("visibilitychange", onVisibilityChange)
  })

  onBeforeUnmount(() => {
    disposed = true
    document.removeEventListener("visibilitychange", onVisibilityChange)
    closeSocket()
  })

  return {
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
  }
}
