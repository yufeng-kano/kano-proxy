import { expect, it } from "vitest"
import { createSSRApp, defineComponent, h } from "vue"
import { renderToString } from "vue/server-renderer"
import CliSection from "@/components/providers/CliSection.vue"
import { reachableSharedCli, useCli } from "@/composables/useCli"
import { webExtensionsKey } from "@/extensions"
import type { CliProvider, SharedCliProvider } from "@/types"

// docs/admin-ui.md § CLI section: a CLI provider lent by a teammate follows the
// viewer's own rows, read-only. Rendered on the server renderer like the other
// row tests: what is pinned here is what the resting table shows.

const own: CliProvider = {
  id: "cliprov_own",
  slug: "my-mac",
  name: "My Mac",
  format: "openai",
  connected: true,
  account_id: "acc_own",
  models: ["llama3"],
  models_updated_at: null,
  device_name: "studio",
  strip_fast_mode: false,
  strip_claude_code_line: false,
  force_cache_ttl_1h: false,
  request_body: null,
}

function shared(overrides: Partial<SharedCliProvider> = {}): SharedCliProvider {
  return {
    id: "cliprov_team",
    slug: "team-box",
    name: "Team box",
    format: "anthropic",
    connected: false,
    account_id: "acc_lent",
    models: ["qwen3", "llama3"],
    models_updated_at: null,
    share: { teamId: "t", teamName: "Team", ownerLabel: "owner@example.com" },
    usage: { windows: [{ label: "Cap", utilization: 40, resets_at: null }] },
    shadowed: false,
    strip_fast_mode: true,
    strip_claude_code_line: false,
    force_cache_ttl_1h: false,
    has_request_body: true,
    ...overrides,
  }
}

/** Marks each row it is rendered on, so the test can see which rows got it. */
const Accessory = defineComponent({
  props: { provider: String, accountId: String, label: String },
  setup: (props) => () => h("i", { "data-accessory": `${props.provider}:${props.accountId}` }),
})

async function render(rows: { providers: CliProvider[]; shared: SharedCliProvider[] }) {
  const { state } = useCli()
  state.providers = rows.providers
  state.shared = rows.shared
  const app = createSSRApp({ render: () => h(CliSection) })
  app.provide(webExtensionsKey, { providerRowAccessory: Accessory })
  return renderToString(app)
}

it("lists a lent provider after the viewer's own, read-only, without the owner's device", async () => {
  const html = await render({ providers: [own], shared: [shared()] })
  expect(html.indexOf("My Mac")).toBeLessThan(html.indexOf("Team box"))
  expect(html).toContain("team-box/*")
  expect(html).toContain("Shared by owner@example.com")
  expect(html).toContain("Fast mode removed")
  expect(html).toContain("Custom request fields")
  expect(html).toContain("2 models")
  expect(html).toContain("Offline")
  expect(html).toContain("Cap")
  expect(html).toContain("studio")
  // The edition's line rides on the viewer's own row only.
  expect(html).toContain('data-accessory="cli:acc_own"')
  expect(html).not.toContain("acc_lent")
})

it("reads Unavailable on a lent provider the viewer's own slug shadows, and lists it with nothing of their own", async () => {
  const html = await render({ providers: [], shared: [shared({ shadowed: true, usage: null })] })
  expect(html).toContain("Unavailable")
  expect(html).toContain("You already have a provider with this prefix")
  expect(html).not.toContain("No CLI providers yet")
  expect(html).not.toContain('class="windows"')
})

it("offers only unshadowed shared CLI providers to the pages that route, filter or list by slug", () => {
  const reachable = shared()
  const mine = shared({ id: "cliprov_dup", slug: "my-mac", shadowed: true })
  expect(reachableSharedCli([reachable, mine])).toEqual([reachable])
  expect(reachableSharedCli(null)).toEqual([])
})
