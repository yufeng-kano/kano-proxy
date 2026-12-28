import { afterEach, beforeEach, describe, expect, it, vi } from "vitest"
import { createRenderer, h } from "vue"
import { useRemoteSession } from "@/composables/useRemoteSession"
import type { RemoteSession } from "@/types"

// docs/remote-control.md: the page's sessions and the open one's relay socket.

class FakeSocket {
  static OPEN = 1
  static all: FakeSocket[] = []
  readyState = 0
  sent: string[] = []
  closed = false
  onopen: (() => void) | null = null
  onmessage: ((event: { data: string }) => void) | null = null
  onclose: (() => void) | null = null
  constructor(readonly url: string) {
    FakeSocket.all.push(this)
  }
  open() {
    this.readyState = 1
    this.onopen?.()
  }
  receive(frame: object) {
    this.onmessage?.({ data: JSON.stringify(frame) })
  }
  send(data: string) {
    this.sent.push(data)
  }
  close() {
    this.closed = true
    this.readyState = 3
    this.onclose?.()
  }
}

const session = (id: string, status = "ready"): RemoteSession => ({
  id,
  title: id,
  cwd: `/work/${id}`,
  started_at: 0,
  updated_at: 0,
  status,
  queued: 0,
})
const line = (text: string) => JSON.stringify({ type: "user", message: { role: "user", content: text } })

let listed: RemoteSession[]
let unmount: () => void

/** Runs the composable inside a component, so its mount and unmount hooks run without a DOM. */
async function mount() {
  let state!: ReturnType<typeof useRemoteSession>
  const { createApp } = createRenderer<object, object>({
    patchProp: () => {},
    insert: () => {},
    remove: () => {},
    createElement: () => ({}),
    createText: () => ({}),
    createComment: () => ({}),
    setText: () => {},
    setElementText: () => {},
    parentNode: () => null,
    nextSibling: () => null,
  })
  const app = createApp({
    setup() {
      state = useRemoteSession()
      return () => h("div")
    },
  })
  app.mount({})
  unmount = () => app.unmount()
  await vi.waitFor(() => expect(state.loading.value).toBe(false))
  return state
}

beforeEach(() => {
  vi.useFakeTimers({ toFake: ["setTimeout", "clearTimeout"] })
  FakeSocket.all = []
  listed = [session("a"), session("b")]
  vi.stubGlobal("WebSocket", FakeSocket)
  vi.stubGlobal("window", { location: { protocol: "https:", host: "app.test" }, setTimeout, clearTimeout })
  vi.stubGlobal("document", { addEventListener: () => {}, removeEventListener: () => {}, visibilityState: "visible" })
  vi.stubGlobal("fetch", vi.fn(async () => new Response(JSON.stringify({ sessions: listed }), { status: 200 })))
})

afterEach(() => {
  unmount()
  vi.useRealTimers()
  vi.unstubAllGlobals()
})

describe("useRemoteSession", () => {
  it("opens the first session and follows its transcript", async () => {
    const state = await mount()
    const [socket] = FakeSocket.all
    expect(socket.url).toBe("wss://app.test/api/remote-control/sessions/a/stream")
    expect(state.send({ t: "key", key: "up" })).toBe(false)

    socket.open()
    socket.receive({ t: "snapshot", session: session("a", "working"), transcript: [line("one")], terminal: "screen" })
    expect(state.statusValue.value).toBe("working")
    expect(state.sessions.value[0].status).toBe("working")
    expect(state.terminal.value).toBe("screen")

    const before = state.revision.value
    socket.receive({ t: "line", line: line("two") })
    expect(state.timeline.value).toEqual([{ kind: "user", text: "one" }, { kind: "user", text: "two" }])
    expect(state.revision.value).toBe(before + 1)

    expect(state.send({ t: "key", key: "up" })).toBe(true)
    expect(socket.sent).toEqual(['{"t":"key","key":"up"}'])
  })

  it("starts clean on another session and ignores the one it left", async () => {
    const state = await mount()
    const [first] = FakeSocket.all
    first.open()
    first.receive({ t: "snapshot", session: session("a"), transcript: [line("one")] })
    const opening = state.opening.value

    state.selectSession("b")
    expect(first.closed).toBe(true)
    expect(state.opening.value).toBe(opening + 1)
    expect(state.timeline.value).toEqual([])
    first.receive({ t: "line", line: line("late") })
    expect(state.timeline.value).toEqual([])

    // Pressing the open session again changes nothing.
    state.selectSession("b")
    expect(state.opening.value).toBe(opening + 1)
    expect(FakeSocket.all).toHaveLength(2)
  })

  it("retries a dropped socket with growing delays, then waits for the user", async () => {
    const state = await mount()
    for (let attempt = 1; attempt <= 6; attempt += 1) {
      FakeSocket.all.at(-1)!.close()
      expect(state.offline.value).toBe(true)
      vi.advanceTimersByTime(1500 * attempt - 1)
      expect(FakeSocket.all).toHaveLength(attempt)
      vi.advanceTimersByTime(1)
      expect(FakeSocket.all).toHaveLength(attempt + 1)
    }
    FakeSocket.all.at(-1)!.close()
    vi.advanceTimersByTime(60_000)
    expect(FakeSocket.all).toHaveLength(7)

    state.reconnect()
    FakeSocket.all.at(-1)!.open()
    expect(state.offline.value).toBe(false)
  })

  it("closes a session that is no longer live and stops retrying on unmount", async () => {
    const state = await mount()
    listed = []
    await state.loadSessions()
    expect(state.selectedId.value).toBeNull()
    expect(FakeSocket.all[0].closed).toBe(true)

    state.selectSession("b")
    const last = FakeSocket.all.at(-1)!
    unmount()
    expect(last.closed).toBe(true)
    vi.advanceTimersByTime(60_000)
    expect(FakeSocket.all).toHaveLength(2)
  })
})
