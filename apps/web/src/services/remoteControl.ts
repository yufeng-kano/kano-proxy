/**
 * Remote Control transcript rendering (docs/remote-control.md): turns the raw
 * Claude Code session JSONL lines into a small, escaped display model. This is
 * a display parser, never a second source of truth — unknown entries are skipped.
 */

import type { MessageKey } from "@/i18n"
import type { RemoteDialog } from "@/types"

export type ChatBlock =
  | { kind: "text"; text: string }
  | { kind: "thinking"; text: string }
  | { kind: "tool"; id: string; name: string; detail: string; input: string }

export type ChatItem =
  | { kind: "user"; text: string }
  | { kind: "assistant"; blocks: ChatBlock[]; model?: string }
  | { kind: "toolResult"; toolUseId: string; name: string | null; text: string; isError: boolean }
  /** What Claude Code itself printed, such as a slash command's answer. */
  | { kind: "notice"; text: string }
  | { kind: "compacted" }

/** One line inside an activity row: a thought, or a tool call paired with its result. */
export type ActivityStep =
  | { kind: "thinking"; text: string }
  | { kind: "tool"; id: string; name: string | null; detail: string; input: string; result: { text: string; isError: boolean } | null }

/** What the conversation column renders, top to bottom. */
export type TimelineEntry =
  | { kind: "user"; text: string }
  | { kind: "text"; text: string }
  | { kind: "interrupted" }
  | { kind: "notice"; text: string }
  | { kind: "compacted" }
  | { kind: "activity"; steps: ActivityStep[] }

export function escapeHtml(value: string): string {
  return value
    .replace(/&/g, "&amp;")
    .replace(/</g, "&lt;")
    .replace(/>/g, "&gt;")
    .replace(/"/g, "&quot;")
    .replace(/'/g, "&#39;")
}

function renderInline(input: string): string {
  const codes: string[] = []
  let text = input.replace(/`([^`\n]+)`/g, (_all, code: string) => {
    codes.push(code)
    return `\u0000${codes.length - 1}\u0000`
  })
  text = text.replace(/\*\*([^*]+)\*\*/g, "<strong>$1</strong>")
  text = text.replace(/\[([^\]]+)\]\((https?:\/\/[^\s)]+)\)/g, '<a href="$2" target="_blank" rel="noopener noreferrer">$1</a>')
  return text.replace(/\u0000(\d+)\u0000/g, (_all, index: string) => `<code>${codes[Number(index)] ?? ""}</code>`)
}

const HEADING = /^(#{1,6})\s+(.+)$/
const RULE = /^\s*([-*_])(?:\s*\1){2,}\s*$/
const QUOTE = /^\s*&gt;\s?/
const LIST_ITEM = /^(\s*)([-*+]|\d{1,9}[.)])\s+(.*)$/
const TABLE_DIVIDER = /^\s*\|?\s*:?-+:?\s*(?:\|\s*:?-+:?\s*)*\|?\s*$/

function isTableStart(lines: readonly string[], index: number): boolean {
  const divider = lines[index + 1]
  return lines[index].includes("|") && divider !== undefined && divider.includes("|") && TABLE_DIVIDER.test(divider)
}

function tableRow(line: string, tag: "th" | "td"): string {
  const cells = line
    .trim()
    .replace(/\\\|/g, "\u0001")
    .replace(/^\|/, "")
    .replace(/\|$/, "")
    .split("|")
  return `<tr>${cells.map((cell) => `<${tag}>${renderInline(cell.trim().replace(/\u0001/g, "|"))}</${tag}>`).join("")}</tr>`
}

/** Consumes the list starting at `start`; deeper-indented lines belong to the item above them. */
function renderList(lines: readonly string[], start: number): { html: string; next: number } {
  const [, lead, marker] = LIST_ITEM.exec(lines[start])!
  const indent = lead.length
  const ordered = /\d/.test(marker)
  const items: string[][] = []
  let index = start
  while (index < lines.length) {
    const line = lines[index]
    if (!line.trim()) {
      const following = lines.slice(index).find((candidate) => candidate.trim())
      if (following === undefined) break
      const item = LIST_ITEM.exec(following)
      const nested = following.search(/\S/) > indent
      if (!nested && (!item || /\d/.test(item[2]) !== ordered)) break
      items[items.length - 1].push("")
      index += 1
      continue
    }
    const item = LIST_ITEM.exec(line)
    const depth = line.search(/\S/)
    if (item && depth <= indent) {
      if (/\d/.test(item[2]) !== ordered || RULE.test(line)) break
      items.push([item[3]])
    } else if (depth > indent) {
      items[items.length - 1].push(line.slice(Math.min(depth, indent + 2)))
    } else {
      break
    }
    index += 1
  }
  const body = items.map(([first, ...rest]) => `<li>${renderInline(first)}${renderBlocks(rest)}</li>`).join("")
  const from = ordered ? Number.parseInt(marker, 10) : 1
  const open = ordered ? (from === 1 ? "<ol>" : `<ol start="${from}">`) : "<ul>"
  return { html: `${open}${body}</${ordered ? "ol" : "ul"}>`, next: index }
}

/** Block-level pass over already-escaped lines. */
function renderBlocks(lines: readonly string[]): string {
  let html = ""
  let paragraph: string[] = []
  const flush = () => {
    if (paragraph.length > 0) html += `<p>${paragraph.map(renderInline).join("<br>")}</p>`
    paragraph = []
  }
  let index = 0
  while (index < lines.length) {
    const line = lines[index]
    const heading = HEADING.exec(line)
    if (!line.trim()) {
      flush()
      index += 1
    } else if (heading) {
      flush()
      const tag = heading[1].length <= 2 ? "h3" : "h4"
      html += `<${tag}>${renderInline(heading[2])}</${tag}>`
      index += 1
    } else if (RULE.test(line)) {
      flush()
      html += "<hr>"
      index += 1
    } else if (isTableStart(lines, index)) {
      flush()
      const head = tableRow(line, "th")
      index += 2
      let rows = ""
      while (index < lines.length && lines[index].includes("|")) {
        rows += tableRow(lines[index], "td")
        index += 1
      }
      html += `<div class="table-scroll"><table><thead>${head}</thead><tbody>${rows}</tbody></table></div>`
    } else if (QUOTE.test(line)) {
      flush()
      const quoted: string[] = []
      while (index < lines.length && QUOTE.test(lines[index])) {
        quoted.push(lines[index].replace(QUOTE, ""))
        index += 1
      }
      html += `<blockquote>${renderBlocks(quoted)}</blockquote>`
    } else if (LIST_ITEM.test(line)) {
      flush()
      const list = renderList(lines, index)
      html += list.html
      index = list.next
    } else {
      paragraph.push(line)
      index += 1
    }
  }
  flush()
  return html
}

/** Escapes first, then applies the small Markdown subset; safe for `v-html`. */
export function renderMarkdown(source: string): string {
  return escapeHtml(source)
    .split(/(```[\s\S]*?```)/g)
    .map((part) => {
      const fenced = /^```([\w-]*)\n?([\s\S]*?)```$/.exec(part)
      if (fenced) return `<pre><code>${fenced[2].replace(/\n$/, "")}</code></pre>`
      return renderBlocks(part.split("\n"))
    })
    .join("")
}

function contentText(value: unknown): string {
  if (typeof value === "string") return value
  if (!Array.isArray(value)) return ""
  return value
    .map((block) => {
      if (typeof block === "string") return block
      if (block && typeof block === "object") {
        const item = block as Record<string, unknown>
        if (item.type === "text" && typeof item.text === "string") return item.text
        if (item.type === "image") return "[image]"
      }
      return ""
    })
    .filter(Boolean)
    .join("\n")
}

function prettyJson(value: unknown): string {
  if (value === undefined) return ""
  try {
    const text = JSON.stringify(value, null, 2) ?? ""
    return text.length > 4000 ? `${text.slice(0, 4000)}\n…` : text
  } catch {
    return String(value)
  }
}

/** Input fields that say what a call is doing, most readable first. */
const DETAIL_FIELDS = ["description", "command", "file_path", "path", "pattern", "query", "url", "prompt"]

function toolDetail(input: unknown): string {
  if (!input || typeof input !== "object") return ""
  const fields = input as Record<string, unknown>
  for (const field of DETAIL_FIELDS) {
    const value = fields[field]
    if (typeof value === "string" && value.trim()) return value.trim().split("\n")[0].slice(0, 200)
  }
  return ""
}

type ToolNameMap = Map<string, string>

type TranscriptEntry = Record<string, unknown>

/** One JSONL line, or null when it is malformed. */
export function parseEntry(line: string): TranscriptEntry | null {
  try {
    const parsed = JSON.parse(line) as unknown
    return parsed && typeof parsed === "object" ? (parsed as TranscriptEntry) : null
  } catch {
    return null
  }
}

function tagged(text: string, tag: string): string | null {
  return new RegExp(`<${tag}>([\\s\\S]*?)</${tag}>`).exec(text)?.[1].trim() ?? null
}

/** A slash command as it was typed: Claude Code records it as tags, not as a message. */
function slashCommand(text: string): { name: string; args: string } | null {
  const name = tagged(text, "command-name")
  return name ? { name, args: tagged(text, "command-args") ?? "" } : null
}

/** A slash command's printed answer, without its terminal colors. */
function commandOutput(text: string): string | null {
  return tagged(text, "local-command-stdout")?.replace(/\u001b\[[0-9;]*m/g, "") ?? null
}

function pushUserText(items: ChatItem[], text: string): void {
  if (!text.trim() || text.startsWith("<local-command-caveat>")) return
  const command = slashCommand(text)
  const output = commandOutput(text)
  if (command) items.push({ kind: "user", text: `${command.name} ${command.args}`.trim() })
  else if (output === null) items.push({ kind: "user", text })
  else if (output) items.push({ kind: "notice", text: output })
}

/** Adds one JSONL line to the display timeline; malformed or unknown labels are ignored. */
export function appendTranscript(items: ChatItem[], line: string, toolNames: ToolNameMap): void {
  const entry = parseEntry(line)
  if (entry) appendEntry(items, entry, toolNames)
}

export function appendEntry(items: ChatItem[], entry: TranscriptEntry, toolNames: ToolNameMap): void {
  const type = entry.type
  const message = entry.message && typeof entry.message === "object" ? (entry.message as Record<string, unknown>) : null
  const content = message?.content
  if (type === "system") {
    if (entry.subtype === "compact_boundary") items.push({ kind: "compacted" })
    else if (entry.subtype === "local_command" && typeof entry.content === "string") pushUserText(items, entry.content)
    return
  }
  if (type === "user") {
    // The summary a compaction leaves for the model is not something the user said.
    if (entry.isMeta === true || entry.isCompactSummary === true) return
    if (typeof content === "string") {
      pushUserText(items, content)
      return
    }
    if (!Array.isArray(content)) return
    for (const block of content) {
      if (!block || typeof block !== "object") continue
      const item = block as Record<string, unknown>
      if (item.type === "text" && typeof item.text === "string" && item.text.trim()) {
        items.push({ kind: "user", text: item.text })
      } else if (item.type === "tool_result") {
        const id = typeof item.tool_use_id === "string" ? item.tool_use_id : ""
        items.push({
          kind: "toolResult",
          toolUseId: id,
          name: toolNames.get(id) ?? null,
          text: contentText(item.content),
          isError: item.is_error === true,
        })
      }
    }
    return
  }
  if (type === "assistant") {
    // Claude Code writes its own notices under a placeholder such as "<synthetic>".
    const model = typeof message?.model === "string" && !message.model.startsWith("<") ? message.model : undefined
    if (!Array.isArray(content)) {
      const text = contentText(content)
      if (text.trim()) items.push({ kind: "assistant", blocks: [{ kind: "text", text }], model })
      return
    }
    const blocks: ChatBlock[] = []
    for (const block of content) {
      if (!block || typeof block !== "object") continue
      const item = block as Record<string, unknown>
      if (item.type === "text" && typeof item.text === "string" && item.text.trim()) {
        blocks.push({ kind: "text", text: item.text })
      } else if (item.type === "thinking" && typeof item.thinking === "string" && item.thinking.trim()) {
        blocks.push({ kind: "thinking", text: item.thinking })
      } else if (item.type === "tool_use" && typeof item.name === "string") {
        const id = typeof item.id === "string" ? item.id : ""
        if (id) toolNames.set(id, item.name)
        blocks.push({ kind: "tool", id, name: item.name, detail: toolDetail(item.input), input: prettyJson(item.input) })
      }
    }
    if (blocks.length === 0) return
    const last = items[items.length - 1]
    if (last?.kind === "assistant") {
      last.blocks.push(...blocks)
      last.model = model ?? last.model
    } else items.push({ kind: "assistant", blocks, model })
  }
}

export function buildTimeline(lines: readonly string[]): { items: ChatItem[]; toolNames: ToolNameMap } {
  const items: ChatItem[] = []
  const toolNames: ToolNameMap = new Map()
  for (const line of lines) appendTranscript(items, line, toolNames)
  return { items, toolNames }
}

const INTERRUPTED = /^\[Request interrupted by user[^\]]*\]$/

/**
 * Folds the timeline into what the page draws: prose stays prose, and every run
 * of thinking, tool calls and results between two pieces of prose becomes one
 * activity row. Append-only input keeps every earlier entry at its index.
 */
export function groupTimeline(items: readonly ChatItem[]): TimelineEntry[] {
  const entries: TimelineEntry[] = []
  const calls = new Map<string, Extract<ActivityStep, { kind: "tool" }>>()
  const addStep = (step: ActivityStep) => {
    const last = entries[entries.length - 1]
    if (last?.kind === "activity") last.steps.push(step)
    else entries.push({ kind: "activity", steps: [step] })
  }
  for (const item of items) {
    if (item.kind === "user") {
      entries.push(INTERRUPTED.test(item.text.trim()) ? { kind: "interrupted" } : { kind: "user", text: item.text })
    } else if (item.kind === "notice" || item.kind === "compacted") {
      entries.push(item)
    } else if (item.kind === "toolResult") {
      const result = { text: item.text, isError: item.isError }
      const call = calls.get(item.toolUseId)
      if (call) call.result = result
      // The call itself fell off the front of a truncated transcript.
      else addStep({ kind: "tool", id: item.toolUseId, name: item.name, detail: "", input: "", result })
    } else {
      for (const block of item.blocks) {
        if (block.kind === "text") {
          entries.push({ kind: "text", text: block.text })
        } else if (block.kind === "thinking") {
          addStep({ kind: "thinking", text: block.text })
        } else {
          const step: Extract<ActivityStep, { kind: "tool" }> = { ...block, result: null }
          if (block.id) calls.set(block.id, step)
          addStep(step)
        }
      }
    }
  }
  return entries
}

/** Token counts exactly as one answer's `message.usage` states them. */
export type TokenUsage = { input: number; cacheRead: number; cacheWrite: number; output: number }

/** What the session file says about the session itself, beside the conversation. */
export type SessionFacts = {
  /** The newest answer's model, or the one a later `/model <name>` switched to. */
  model: string | null
  /** The mode of the newest turn; Claude Code writes it when a turn starts, not on Shift+Tab. */
  permissionMode: string | null
  /** Usage of the newest answer; null before the first one and right after a compaction. */
  latest: TokenUsage | null
  /** By message id: one answer spans several lines that repeat the same usage. */
  answers: Map<string, TokenUsage>
  compaction: { at: string | null; before: number | null; after: number | null } | null
  /** `/model` argument whose confirmation has not been read yet. */
  requestedModel: string | null
}

export function newSessionFacts(): SessionFacts {
  return { model: null, permissionMode: null, latest: null, answers: new Map(), compaction: null, requestedModel: null }
}

function count(value: unknown): number {
  return typeof value === "number" && Number.isFinite(value) && value > 0 ? value : 0
}

function text(value: unknown): string | null {
  return typeof value === "string" && value ? value : null
}

function record(value: unknown): Record<string, unknown> | null {
  return value && typeof value === "object" && !Array.isArray(value) ? (value as Record<string, unknown>) : null
}

/** Reads one entry into `facts`. Subagents keep their own context, so theirs are skipped. */
export function trackEntry(facts: SessionFacts, entry: TranscriptEntry): void {
  if (entry.isSidechain === true) return
  const message = record(entry.message)
  switch (entry.type) {
    case "permission-mode":
      facts.permissionMode = text(entry.permissionMode) ?? facts.permissionMode
      break
    case "mode":
      // "normal" says nothing about permissions; any other mode is worth naming.
      if (entry.mode !== "normal") facts.permissionMode = text(entry.mode) ?? facts.permissionMode
      break
    case "assistant": {
      const model = text(message?.model)
      if (!model || model.startsWith("<")) break
      facts.model = model
      const usage = record(message?.usage)
      if (!usage) break
      const tokens: TokenUsage = {
        input: count(usage.input_tokens),
        cacheRead: count(usage.cache_read_input_tokens),
        cacheWrite: count(usage.cache_creation_input_tokens),
        output: count(usage.output_tokens),
      }
      if (contextTokens(tokens) === 0) break
      facts.latest = tokens
      facts.answers.set(text(message?.id) ?? text(entry.uuid) ?? String(facts.answers.size), tokens)
      break
    }
    case "system": {
      if (entry.subtype !== "compact_boundary") break
      const metadata = record(entry.compactMetadata)
      facts.compaction = {
        at: text(entry.timestamp),
        before: count(metadata?.preTokens) || null,
        after: count(metadata?.postTokens) || null,
      }
      facts.latest = null
      break
    }
    case "user": {
      facts.permissionMode = text(entry.permissionMode) ?? facts.permissionMode
      if (typeof message?.content !== "string") break
      const command = slashCommand(message.content)
      if (command) {
        facts.requestedModel = command.name === "/model" && command.args ? command.args : null
      } else if (facts.requestedModel && commandOutput(message.content)?.startsWith("Set model to")) {
        facts.model = facts.requestedModel
        facts.requestedModel = null
      }
      break
    }
  }
}

/** Tokens the model read for an answer: what the context held when it was asked. */
export function contextTokens(usage: TokenUsage): number {
  return usage.input + usage.cacheRead + usage.cacheWrite
}

export function sessionTotals(facts: SessionFacts): TokenUsage {
  const total: TokenUsage = { input: 0, cacheRead: 0, cacheWrite: 0, output: 0 }
  for (const usage of facts.answers.values()) {
    total.input += usage.input
    total.cacheRead += usage.cacheRead
    total.cacheWrite += usage.cacheWrite
    total.output += usage.output
  }
  return total
}

/** Claude Code's permission modes by their session-file id; an unknown one is shown as it is. */
export const PERMISSION_MODE_KEY: Record<string, MessageKey> = {
  default: "remote.mode.default",
  acceptEdits: "remote.mode.acceptEdits",
  plan: "remote.mode.plan",
  auto: "remote.mode.auto",
  bypassPermissions: "remote.mode.bypassPermissions",
  dontAsk: "remote.mode.dontAsk",
}

/** The relayed dialog, or null when it is not one the page can offer. */
export function parseDialog(value: unknown): RemoteDialog | null {
  const dialog = record(value)
  const id = text(dialog?.id)
  if (!dialog || !id || !Array.isArray(dialog.options)) return null
  const options = dialog.options.map((option) => ({ label: text(record(option)?.label), detail: text(record(option)?.detail) }))
  if (options.length < 2 || options.some((option) => !option.label)) return null
  return {
    id,
    title: text(dialog.title),
    body: Array.isArray(dialog.body) ? dialog.body.filter((line): line is string => typeof line === "string") : [],
    question: text(dialog.question),
    options: options as RemoteDialog["options"],
    selected: typeof dialog.selected === "number" ? dialog.selected : -1,
    input: dialog.input === true,
    cancel: dialog.cancel === true,
    clipped: dialog.clipped === true,
  }
}
