import { afterEach, expect, it, vi } from "vitest"
import { createSSRApp, h, type Component } from "vue"
import { renderToString, type SSRContext } from "vue/server-renderer"
import CustomProviderDialog from "@/components/CustomProviderDialog.vue"
import AccountCard from "@/components/providers/AccountCard.vue"
import CustomProviderCard from "@/components/providers/CustomProviderCard.vue"
import EditAccountDialog from "@/components/providers/EditAccountDialog.vue"
import EditCliProviderDialog from "@/components/providers/EditCliProviderDialog.vue"
import RequestBodyEditor from "@/components/providers/RequestBodyEditor.vue"
import {
  MAX_REQUEST_BODY_BYTES,
  parseRequestBodyDraft,
  requestBodyDocsHref,
} from "@/components/providers/requestBody"
import { requestEditSnapshot, requestEditsPatch } from "@/components/providers/requestEdits"
import RequestEditSwitches from "@/components/providers/RequestEditSwitches.vue"
import { updateAccountEdits, updateAccountSettings } from "@/services/api"
import type { CliProvider, CustomProvider, ProviderAccount } from "@/types"

// Server-rendered like providerRows.test.ts: the app has no DOM test
// environment, and what these pin is which switches and tags a row shows.
// Dialogs teleport to <body>, so their markup lands in the SSR context.

async function render(component: Component, props: Record<string, unknown>) {
  const ctx: SSRContext = {}
  const html = await renderToString(createSSRApp({ render: () => h(component, props) }), ctx)
  return html + Object.values(ctx.teleports ?? {}).join("")
}

function cliProvider(overrides: Partial<CliProvider> = {}): CliProvider {
  return {
    id: "cli-1",
    slug: "local-gw",
    name: "Local gateway",
    format: "anthropic",
    connected: true,
    account_id: "acct-cli",
    models: ["m1"],
    models_updated_at: null,
    device_name: "laptop",
    strip_fast_mode: false,
    strip_claude_code_line: false,
    force_cache_ttl_1h: false,
    request_body: null,
    ...overrides,
  }
}

function endpoint(overrides: Partial<CustomProvider> = {}): CustomProvider {
  return {
    id: "cp-1",
    slug: "gateway",
    name: "Gateway",
    format: "anthropic",
    base_url: "https://gateway.example.com",
    count_tokens_mode: "estimate",
    count_tokens_url: null,
    models_mode: "auto",
    manual_models: [],
    key_mask: "sk-abc…f3a2",
    account_id: "acct-1",
    status: "active",
    strip_fast_mode: false,
    strip_claude_code_line: false,
    force_cache_ttl_1h: false,
    request_body: null,
    ...overrides,
  }
}

function account(overrides: Partial<ProviderAccount> = {}): ProviderAccount {
  return {
    id: "acct-1",
    status: "active",
    label: "owner@example.com",
    custom_label: null,
    account: { email: "owner@example.com", plan_type: "claude_max" },
    usage: { windows: [{ label: "5h", utilization: 40, resets_at: null }] },
    error: null,
    allow_credits: false,
    on_credits: false,
    strip_fast_mode: false,
    strip_claude_code_line: false,
    force_cache_ttl_1h: false,
    benched: false,
    sign_in_expires_at: null,
    ...overrides,
  }
}

const shared = { teamId: "team-1", teamName: "Team", ownerLabel: "owner@example.com" }

afterEach(() => {
  vi.unstubAllGlobals()
})

it("offers fast mode and the cache switch only where the caller says the target acts on them", async () => {
  const all = await render(RequestEditSwitches, {
    stripFastMode: true,
    stripClaudeCodeLine: false,
    forceCacheTtl1h: false,
    offerFastMode: true,
    offerCache: true,
  })
  expect(all).toContain("Remove fast mode")
  expect(all).toContain("Hide Claude Code identity")
  expect(all).toContain("Keep prompt cache for 1 hour")
  // Each box paints the stored value, not a default.
  expect(all).toMatch(/<input[^>]*type="checkbox"[^>]*checked[^>]*>[\s\S]*Remove fast mode/)
  expect(all.match(/checked/g)).toHaveLength(1)

  // The line is the one switch every target offers.
  const lineOnly = await render(RequestEditSwitches, {
    stripFastMode: false,
    stripClaudeCodeLine: true,
    forceCacheTtl1h: false,
    offerFastMode: false,
    offerCache: false,
  })
  expect(lineOnly).not.toContain("Remove fast mode")
  expect(lineOnly).not.toContain("Keep prompt cache for 1 hour")
  expect(lineOnly).toContain("Hide Claude Code identity")
})

it("tags an endpoint whose switch is on, and never expands its switches in the list", async () => {
  const closed = await render(CustomProviderCard, {
    provider: endpoint({ strip_fast_mode: true }),
  })
  expect(closed).toContain("Fast mode removed")
  expect(closed).not.toContain("Claude Code identity hidden")
  expect(closed).not.toContain("Remove fast mode")

  // The gate opens the row's actions; the request edits stay in the dialog, so
  // a long list does not grow when editing starts.
  const open = await render(CustomProviderCard, {
    provider: endpoint({ strip_claude_code_line: true }),
    editing: true,
  })
  expect(open).toContain("Claude Code identity hidden")
  expect(open).not.toContain("Remove fast mode")
  expect(open).not.toContain("Custom request fields (JSON)")
  expect(open).not.toContain("<textarea")
})

it("keeps an own account row as short as a custom endpoint: the gate adds actions, the pencil opens the rest", async () => {
  const open = await render(AccountCard, {
    account: account({ strip_fast_mode: true }),
    provider: "claude-code",
    editing: true,
  })
  expect(open).toContain("Fast mode removed")
  expect(open).toContain('aria-label="Edit owner@example.com"')
  expect(open).not.toContain("Remove fast mode")
  expect(open).not.toContain('type="checkbox"')

  const closed = await render(AccountCard, {
    account: account({ strip_fast_mode: true }),
    provider: "claude-code",
  })
  expect(closed).toContain("Fast mode removed")
  expect(closed).not.toContain("Edit owner@example.com")
})

it("opens each account's own values in the edit dialog, with the name's fallback in view", async () => {
  const first = await render(EditAccountDialog, {
    account: account({ strip_fast_mode: true, custom_label: "Work" }),
    provider: "claude-code",
    identity: "owner@example.com",
  })
  expect(first).toContain("Edit account")
  expect(first).toContain('value="Work"')
  expect(first).toContain('placeholder="owner@example.com"')
  expect(first).toContain("Remove fast mode")
  expect(first.match(/checked/g)).toHaveLength(1)
  expect(first).toContain("Save changes")

  // A second row of the same pool keeps its own value.
  const second = await render(EditAccountDialog, {
    account: account({ id: "acct-2" }),
    provider: "claude-code",
    identity: "owner@example.com",
  })
  expect(second).not.toContain("checked")
  expect(second).not.toContain('value="Work"')
})

it("offers the cache switch only on Claude Code accounts and Anthropic-format endpoints", async () => {
  const claude = await render(EditAccountDialog, {
    account: account({ force_cache_ttl_1h: true }),
    provider: "claude-code",
    identity: "owner@example.com",
  })
  expect(claude).toContain("Keep prompt cache for 1 hour")
  expect(claude.match(/checked/g)).toHaveLength(1)
  // Their conversion drops cache markers, so the switch would change nothing.
  for (const provider of ["codex", "grok", "antigravity", "opencode-go"]) {
    const html = await render(EditAccountDialog, { account: account(), provider, identity: "x" })
    expect(html).not.toContain("Keep prompt cache for 1 hour")
  }

  const anthropic = await render(CustomProviderDialog, { provider: endpoint() })
  expect(anthropic).toContain("Keep prompt cache for 1 hour")
  const openai = await render(CustomProviderDialog, {
    provider: endpoint({ format: "openai" }),
  })
  expect(openai).toContain("Hide Claude Code identity")
  expect(openai).not.toContain("Keep prompt cache for 1 hour")

  // The tag shows with the gate closed, and on a shared row as the owner's setting.
  const closed = await render(CustomProviderCard, { provider: endpoint({ force_cache_ttl_1h: true }) })
  expect(closed).toContain("Cache kept 1 hour")
  expect(closed).not.toContain("Keep prompt cache for 1 hour")
  const lent = await render(AccountCard, {
    account: account({ share: shared, force_cache_ttl_1h: true }),
    provider: "claude-code",
    editing: true,
  })
  expect(lent).toContain("Cache kept 1 hour")
  expect(lent).not.toContain("Keep prompt cache for 1 hour")
})

it("offers only the line on grok and antigravity accounts", async () => {
  for (const provider of ["grok", "antigravity"]) {
    const html = await render(EditAccountDialog, { account: account(), provider, identity: "x" })
    expect(html).toContain("Hide Claude Code identity")
    expect(html).not.toContain("Remove fast mode")
  }
})

it("offers fast mode and the line on OpenCode Go accounts, which forward both", async () => {
  const html = await render(EditAccountDialog, { account: account(), provider: "opencode-go", identity: "x" })
  expect(html).toContain("Hide Claude Code identity")
  expect(html).toContain("Remove fast mode")
})

it("shows a shared row the owner's switches as tags and gives it no pencil", async () => {
  const html = await render(AccountCard, {
    account: account({ share: shared, strip_claude_code_line: true }),
    provider: "claude-code",
    editing: true,
  })
  expect(html).toContain("Claude Code identity hidden")
  expect(html).not.toContain('aria-label="Edit owner@example.com"')
})

it("saves an account's name and switches in one PATCH and keeps only the stored fields", async () => {
  const fetch = vi.fn(async () =>
    new Response(
      JSON.stringify({
        ok: true,
        custom_label: "Work",
        allow_credits: false,
        strip_fast_mode: true,
        strip_claude_code_line: false,
        force_cache_ttl_1h: false,
        request_body: null,
      }),
      { status: 200 },
    ),
  )
  vi.stubGlobal("fetch", fetch)

  const stored = await updateAccountSettings("claude-code", "acct/1", {
    custom_label: "Work",
    strip_fast_mode: true,
  })

  expect(fetch).toHaveBeenCalledTimes(1)
  const [url, init] = fetch.mock.calls[0] as unknown as [string, RequestInit]
  expect(url).toBe("/api/providers/claude-code/accounts/acct%2F1")
  expect(init.method).toBe("PATCH")
  expect(JSON.parse(init.body as string)).toEqual({ custom_label: "Work", strip_fast_mode: true })
  expect(stored).toEqual({
    custom_label: "Work",
    allow_credits: false,
    strip_fast_mode: true,
    strip_claude_code_line: false,
    force_cache_ttl_1h: false,
  })
})

it("sends only the switch that changed, to that account's own row", async () => {
  const fetch = vi.fn(async () =>
    new Response(
      JSON.stringify({
        ok: true,
        custom_label: null,
        allow_credits: false,
        strip_fast_mode: true,
        strip_claude_code_line: false,
        force_cache_ttl_1h: false,
        request_body: null,
      }),
      { status: 200 },
    ),
  )
  vi.stubGlobal("fetch", fetch)

  const stored = await updateAccountEdits("my gateway", "acct/1", { strip_fast_mode: true })

  const [url, init] = fetch.mock.calls[0] as unknown as [string, RequestInit]
  expect(url).toBe("/api/providers/my%20gateway/accounts/acct%2F1")
  expect(init.method).toBe("PATCH")
  // A write that also carried the other switch would overwrite a value the
  // user did not touch.
  expect(JSON.parse(init.body as string)).toEqual({ strip_fast_mode: true })
  expect(stored).toEqual({
    strip_fast_mode: true,
    strip_claude_code_line: false,
    force_cache_ttl_1h: false,
    request_body: null,
  })
})

it("moves the custom request fields editor into the endpoint dialog and tags non-empty values", async () => {
  const saved = { prompt_cache_key: "{{session_id}}", prompt_cache_retention: "24h" }
  const closed = await render(CustomProviderCard, {
    provider: endpoint({ format: "openai", request_body: saved }),
  })
  expect(closed).toContain("Custom request fields")
  expect(closed).not.toContain("Custom request fields (JSON)")

  // The list is the same height with the gate open: the editor is not there.
  const open = await render(CustomProviderCard, {
    provider: endpoint({ format: "openai", request_body: saved }),
    editing: true,
  })
  expect(open).toContain("Custom request fields")
  expect(open).not.toContain("Custom request fields (JSON)")
  expect(open).not.toContain("<textarea")

  const dialog = await render(CustomProviderDialog, {
    provider: endpoint({ format: "openai", request_body: saved }),
  })
  expect(dialog).toContain("Custom request fields (JSON)")
  expect(dialog).toContain('href="/docs/app/providers#request-body-fields"')
  expect(dialog).toContain("prompt_cache_retention")
  expect(dialog).toContain("Insert {{session_id}}")
  // Embedded: the dialog's one footer button saves both tabs.
  expect(dialog).not.toContain("Save fields")
  expect(dialog).toContain("Save changes")

  const editor = await render(RequestBodyEditor, { value: null })
  expect(editor).toContain("Format &amp; variables docs")
  expect(editor).not.toContain(">Clear<")
})

it("offers the Request tab only where an account row can store it", async () => {
  const withRow = await render(CustomProviderDialog, { provider: endpoint() })
  expect(withRow).toContain(">Connection<")
  expect(withRow).toContain(">Request<")

  const keyless = await render(CustomProviderDialog, {
    provider: endpoint({ account_id: null }),
  })
  expect(keyless).not.toContain(">Connection<")
  expect(keyless).not.toContain(">Request<")
  expect(keyless).not.toContain("Custom request fields (JSON)")

  // A new endpoint shows the tab: it is created with its account row.
  const create = await render(CustomProviderDialog, { provider: null })
  expect(create).toContain(">Connection<")
  expect(create).toContain(">Request<")
})

it("counts the request settings that are on in the Request tab label", async () => {
  const html = await render(CustomProviderDialog, {
    provider: endpoint({
      strip_fast_mode: true,
      request_body: { prompt_cache_retention: "24h" },
    }),
  })
  expect(html).toContain("Request (2)")

  const none = await render(CustomProviderDialog, { provider: endpoint() })
  expect(none).toContain(">Request<")
  expect(none).not.toContain("Request (")
})

it("keeps the CLI provider's name and request edits in one dialog", async () => {
  const html = await render(EditCliProviderDialog, { provider: cliProvider() })
  expect(html).toContain("Edit CLI provider")
  expect(html).toContain("Display name")
  expect(html).toContain("Remove fast mode")
  expect(html).toContain("Hide Claude Code identity")
  expect(html).toContain("Keep prompt cache for 1 hour")
  expect(html).toContain("Custom request fields (JSON)")
  expect(html).not.toContain("Save fields")
  expect(html).toContain(">Save<")

  const keyless = await render(EditCliProviderDialog, {
    provider: cliProvider({ account_id: null }),
  })
  expect(keyless).toContain("Display name")
  expect(keyless).not.toContain("Remove fast mode")
  expect(keyless).not.toContain("Custom request fields (JSON)")
})

it("diffs request edits to the fields that changed and the format offers", () => {
  const stored = {
    strip_fast_mode: false,
    strip_claude_code_line: false,
    force_cache_ttl_1h: false,
    request_body: null,
  }
  const both = { fastMode: true, cache: true }

  // Nothing touched: nothing is sent.
  expect(requestEditsPatch(requestEditSnapshot(stored), { ...stored }, both)).toEqual({})

  // Only the flipped switch travels.
  expect(
    requestEditsPatch(requestEditSnapshot(stored), { ...stored, strip_fast_mode: true }, both),
  ).toEqual({ strip_fast_mode: true })

  // A switch the format does not offer is never sent, even when it differs.
  expect(
    requestEditsPatch(
      requestEditSnapshot(stored),
      { ...stored, force_cache_ttl_1h: true },
      { fastMode: true, cache: false },
    ),
  ).toEqual({})

  // `null` and `{}` are both "no fields", so switching between them is not a write.
  expect(
    requestEditsPatch(requestEditSnapshot(stored), { ...stored, request_body: {} }, both),
  ).toEqual({})

  // Clearing a stored body is a write of null.
  const withBody = { ...stored, request_body: { prompt_cache_retention: "24h" } }
  expect(requestEditsPatch(requestEditSnapshot(withBody), stored, both)).toEqual({
    request_body: null,
  })
})

it("validates custom request body drafts and picks the locale-matching docs URL", () => {
  expect(parseRequestBodyDraft("")).toEqual({ ok: true, value: null })
  expect(parseRequestBodyDraft("   {}  ")).toEqual({ ok: true, value: null })
  expect(parseRequestBodyDraft('{"prompt_cache_retention":"24h"}')).toEqual({
    ok: true,
    value: { prompt_cache_retention: "24h" },
  })
  expect(parseRequestBodyDraft("{bad")).toEqual({ ok: false, code: "invalid_json" })
  expect(parseRequestBodyDraft("[1,2]")).toEqual({ ok: false, code: "not_object" })
  expect(parseRequestBodyDraft('"str"')).toEqual({ ok: false, code: "not_object" })
  expect(
    parseRequestBodyDraft(JSON.stringify({ big: "x".repeat(MAX_REQUEST_BODY_BYTES + 1) })),
  ).toEqual({ ok: false, code: "too_large" })

  expect(requestBodyDocsHref("en")).toBe("/docs/app/providers#request-body-fields")
  expect(requestBodyDocsHref("zh-TW")).toBe("/docs/zh-TW/app/providers#request-body-fields")
})

it("shows token-count mode on OpenAI custom cards only when non-default (url or off)", async () => {
  const est = await render(CustomProviderCard, {
    provider: endpoint({ format: "openai", count_tokens_mode: "estimate", count_tokens_url: null }),
  })
  expect(est).not.toContain("Token count")

  const url = await render(CustomProviderCard, {
    provider: endpoint({
      format: "openai",
      count_tokens_mode: "url",
      count_tokens_url: "https://gw.example.com/v1/messages/count_tokens",
    }),
  })
  expect(url).toContain("Token count")
  expect(url).toContain("https://gw.example.com/v1/messages/count_tokens")

  const off = await render(CustomProviderCard, {
    provider: endpoint({ format: "openai", count_tokens_mode: "off", count_tokens_url: null }),
  })
  expect(off).toContain("Token count")
  expect(off).toContain(">Off<")

  const anthropic = await render(CustomProviderCard, {
    provider: endpoint({ format: "anthropic", count_tokens_mode: "off", count_tokens_url: null }),
  })
  expect(anthropic).not.toContain("Token count")
})

it("moves the resolved label with a saved name, so a cleared name never lingers on the row", async () => {
  const store = new Map<string, string>()
  vi.stubGlobal("localStorage", {
    get length() {
      return store.size
    },
    key: (i: number) => [...store.keys()][i] ?? null,
    getItem: (k: string) => store.get(k) ?? null,
    setItem: (k: string, v: string) => void store.set(k, v),
    removeItem: (k: string) => void store.delete(k),
  })
  // The server resolves `label` to the custom name while one is set.
  const named = account({ custom_label: "Work", label: "Work", account: {} })
  vi.stubGlobal("fetch", vi.fn(async () => new Response(JSON.stringify({ accounts: [named], strategy: "ordered" }), { status: 200 })))
  const { useAccounts } = await import("@/composables/useAccounts")
  const accounts = useAccounts()
  accounts.setUserId("u-label")
  await accounts.loadProvider("claude-code", { forceNetwork: true })

  const settings = {
    custom_label: null,
    allow_credits: false,
    strip_fast_mode: false,
    strip_claude_code_line: false,
    force_cache_ttl_1h: false,
  }
  accounts.setAccountSettings("claude-code", named.id, settings)

  const row = accounts.byProvider["claude-code"].data!.accounts[0]!
  expect(row.custom_label).toBeNull()
  expect(row.label).toBeNull()
  // The cache the next paint reads holds the same, not the old name.
  const cached = [...store.values()].find((v) => v.includes(named.id))!
  expect(cached).not.toContain('"Work"')
})
