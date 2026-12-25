import { describe, expect, it } from "vitest"
import {
  appendTranscript,
  buildTimeline,
  contextTokens,
  groupTimeline,
  newSessionFacts,
  parseDialog,
  parseEntry,
  renderMarkdown,
  sessionTotals,
  trackEntry,
} from "@/services/remoteControl"

describe("remote control transcript", () => {
  it("groups assistant blocks and resolves tool result names", () => {
    const lines = [
      JSON.stringify({ type: "user", message: { role: "user", content: "hello" } }),
      JSON.stringify({ type: "assistant", message: { content: [{ type: "thinking", thinking: "plan" }] } }),
      JSON.stringify({ type: "assistant", message: { content: [{ type: "text", text: "doing it" }] } }),
      JSON.stringify({ type: "assistant", message: { content: [{ type: "tool_use", id: "tool-1", name: "Read", input: { path: "a.txt" } }] } }),
      JSON.stringify({ type: "user", message: { content: [{ type: "tool_result", tool_use_id: "tool-1", content: [{ type: "text", text: "file body" }] }] } }),
    ]
    const { items } = buildTimeline(lines)
    expect(items.map((item) => item.kind)).toEqual(["user", "assistant", "toolResult"])
    expect(items[1]).toMatchObject({ kind: "assistant" })
    if (items[1].kind === "assistant") expect(items[1].blocks.map((block) => block.kind)).toEqual(["thinking", "text", "tool"])
    expect(items[2]).toMatchObject({ kind: "toolResult", name: "Read", text: "file body", isError: false })
  })

  it("ignores metadata and malformed lines", () => {
    const items: ReturnType<typeof buildTimeline>["items"] = []
    const names = new Map<string, string>()
    appendTranscript(items, "not json", names)
    appendTranscript(items, JSON.stringify({ type: "user", isMeta: true, message: { content: "hidden" } }), names)
    appendTranscript(items, JSON.stringify({ type: "system", content: "x" }), names)
    expect(items).toEqual([])
  })

  it("renders markdown without executing raw html", () => {
    const html = renderMarkdown("<script>alert(1)</script> **bold** `x` [link](javascript:alert(1))")
    expect(html).not.toContain("<script>")
    expect(html).toContain("&lt;script&gt;")
    expect(html).toContain("<strong>bold</strong>")
    expect(html).toContain("<code>x</code>")
    expect(html).not.toContain('href="javascript:')
  })

  it("renders fenced code blocks escaped", () => {
    const html = renderMarkdown("```js\nconst a = '<x>'\n```")
    expect(html).toContain("<pre><code>const a = &#39;&lt;x&gt;&#39;</code></pre>")
  })

  it("splits blocks without blank lines between them", () => {
    expect(renderMarkdown("Next:\n- one\n- two\n  1. nested\ndone")).toBe(
      "<p>Next:</p><ul><li>one</li><li>two<ol><li>nested</li></ol></li></ul><p>done</p>",
    )
    expect(renderMarkdown("3. third\n\n4. fourth")).toBe('<ol start="3"><li>third</li><li>fourth</li></ol>')
    expect(renderMarkdown("## Title\ntext\n\n---\n> quoted")).toBe(
      "<h3>Title</h3><p>text</p><hr><blockquote><p>quoted</p></blockquote>",
    )
  })

  it("renders tables with escaped cells", () => {
    const html = renderMarkdown("| A | B |\n|---|:-:|\n| <b> | x \\| y |")
    expect(html).toContain("<thead><tr><th>A</th><th>B</th></tr></thead>")
    expect(html).toContain("<tbody><tr><td>&lt;b&gt;</td><td>x | y</td></tr></tbody>")
    expect(renderMarkdown("a | b")).toBe("<p>a | b</p>")
  })

  it("folds thinking and tool calls into one activity row with paired results", () => {
    const assistant = (block: object, model = "model-a") => JSON.stringify({ type: "assistant", message: { model, content: [block] } })
    const result = (id: string, isError = false) =>
      JSON.stringify({ type: "user", message: { content: [{ type: "tool_result", tool_use_id: id, content: "out", is_error: isError }] } })
    const { items } = buildTimeline([
      result("lost"),
      JSON.stringify({ type: "user", message: { content: "go" } }),
      assistant({ type: "thinking", thinking: "plan" }),
      assistant({ type: "tool_use", id: "t1", name: "Bash", input: { command: "ls\n-la" } }),
      result("t1", true),
      assistant({ type: "tool_use", id: "t2", name: "Bash", input: { command: "pwd" } }),
      assistant({ type: "text", text: "done" }, "<synthetic>"),
      JSON.stringify({ type: "user", message: { content: [{ type: "text", text: "[Request interrupted by user]" }] } }),
    ])
    const entries = groupTimeline(items)
    expect(entries.map((entry) => entry.kind)).toEqual(["activity", "user", "activity", "text", "interrupted"])
    expect(entries[2]).toMatchObject({
      steps: [
        { kind: "thinking", text: "plan" },
        { kind: "tool", name: "Bash", detail: "ls", result: { text: "out", isError: true } },
        { kind: "tool", name: "Bash", detail: "pwd", result: null },
      ],
    })
    expect(items.flatMap((item) => (item.kind === "assistant" ? [item.model] : []))).toEqual(["model-a", "model-a"])
  })
})

const command = (name: string, args = "") =>
  user(`<command-name>${name}</command-name>\n            <command-message>x</command-message>\n            <command-args>${args}</command-args>`)
const printed = (text: string) => user(`<local-command-stdout>${text}</local-command-stdout>`)
const user = (content: unknown, extra: object = {}) => JSON.stringify({ type: "user", message: { role: "user", content }, ...extra })
const boundary = JSON.stringify({
  type: "system",
  subtype: "compact_boundary",
  timestamp: "2026-01-01T00:00:00Z",
  compactMetadata: { trigger: "manual", preTokens: 900, postTokens: 90 },
})

function answer(id: string, model: string, usage: object, extra: object = {}): string {
  return JSON.stringify({ type: "assistant", message: { id, model, usage, content: [{ type: "text", text: "x" }] }, ...extra })
}

function track(lines: string[]) {
  const facts = newSessionFacts()
  for (const line of lines) trackEntry(facts, parseEntry(line)!)
  return facts
}

describe("remote control session facts", () => {
  it("shows slash commands and their output, and hides what the user never typed", () => {
    const { items } = buildTimeline([
      user("<local-command-caveat>ignore</local-command-caveat>"),
      command("/model", "any name"),
      printed("Set model to `any name`"),
      printed(""),
      boundary,
      user("This session is being continued", { isCompactSummary: true }),
      command("/compact"),
      printed("\u001b[2mCompacted\u001b[22m"),
    ])
    expect(groupTimeline(items)).toEqual([
      { kind: "user", text: "/model any name" },
      { kind: "notice", text: "Set model to `any name`" },
      { kind: "compacted" },
      { kind: "user", text: "/compact" },
      { kind: "notice", text: "Compacted" },
    ])
  })

  it("follows the permission mode of the newest turn", () => {
    const mode = (permissionMode: string) => JSON.stringify({ type: "permission-mode", permissionMode })
    const normal = JSON.stringify({ type: "mode", mode: "normal" })
    expect(track([]).permissionMode).toBeNull()
    expect(track([mode("auto"), normal]).permissionMode).toBe("auto")
    expect(track([mode("auto"), user("hi", { permissionMode: "plan" }), user("[result]")]).permissionMode).toBe("plan")
    expect(track([normal, JSON.stringify({ type: "mode", mode: "coordinator" })]).permissionMode).toBe("coordinator")
  })

  it("counts an answer once however many lines repeat its usage", () => {
    const usage = { input_tokens: 10, cache_read_input_tokens: 80, cache_creation_input_tokens: 10, output_tokens: 5 }
    const facts = track([
      answer("m1", "model-a", usage),
      answer("m1", "model-a", usage),
      answer("side", "model-b", usage, { isSidechain: true }),
      answer("m2", "model-a", { ...usage, cache_read_input_tokens: 180 }),
      answer("m3", "<synthetic>", { input_tokens: 0 }),
    ])
    expect(facts.model).toBe("model-a")
    expect(contextTokens(facts.latest!)).toBe(200)
    expect(sessionTotals(facts)).toEqual({ input: 20, cacheRead: 260, cacheWrite: 20, output: 10 })
  })

  it("does not claim a context size between a compaction and the next answer", () => {
    const facts = track([answer("m1", "model-a", { input_tokens: 900, output_tokens: 1 }), boundary])
    expect(facts.latest).toBeNull()
    expect(facts.compaction).toEqual({ at: "2026-01-01T00:00:00Z", before: 900, after: 90 })
    expect(sessionTotals(facts).input).toBe(900)
    trackEntry(facts, parseEntry(answer("m2", "model-a", { input_tokens: 90 }))!)
    expect(contextTokens(facts.latest!)).toBe(90)
  })

  it("takes a model switch only once Claude Code confirms it", () => {
    const start = answer("m1", "model-a", { input_tokens: 1 })
    expect(track([start, command("/model", "my alias")]).model).toBe("model-a")
    expect(track([start, command("/model", "my alias"), printed("Kept model as `model-a`")]).model).toBe("model-a")
    expect(track([start, command("/model", "my alias"), printed("Set model to `My alias` and saved")]).model).toBe("my alias")
    expect(track([start, command("/model"), printed("Set model to `Other`")]).model).toBe("model-a")
  })
})

describe("remote control dialogs", () => {
  it("keeps the terminal's own wording", () => {
    const relayed = {
      id: "3",
      title: "Bash command",
      body: ["ls"],
      question: "Do you want to proceed?",
      options: [{ label: "Yes" }, { label: "Yes, and don’t ask again for: ls", detail: "why" }, { label: "No" }],
      selected: 1,
      input: false,
      cancel: true,
      clipped: false,
    }
    expect(parseDialog(relayed)).toEqual({
      ...relayed,
      options: [
        { label: "Yes", detail: null },
        { label: "Yes, and don’t ask again for: ls", detail: "why" },
        { label: "No", detail: null },
      ],
    })
  })

  it("leaves anything incomplete to the terminal", () => {
    expect(parseDialog(undefined)).toBeNull()
    expect(parseDialog(null)).toBeNull()
    expect(parseDialog({ options: [{ label: "Yes" }, { label: "No" }] })).toBeNull()
    expect(parseDialog({ id: "1", options: [{ label: "Yes" }] })).toBeNull()
    expect(parseDialog({ id: "1", options: [{ label: "Yes" }, {}] })).toBeNull()
  })
})
