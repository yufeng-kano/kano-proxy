import { reactive, ref } from "vue"
import { listAccounts } from "@/services/api"
import {
  CACHE_TTL_MS,
  isAccountsCacheFresh,
  readAccountsCache,
  writeAccountsCache,
} from "@/services/cache"
import { PROVIDER_IDS, type AccountSettings, type AccountsResponse, type ProviderId } from "@/types"

type ProviderState = {
  data: AccountsResponse | null
  loading: boolean
  error: string | null
}

function emptyState(): ProviderState {
  return {
    data: null,
    loading: false,
    error: null,
  }
}

const byProvider = reactive<Record<ProviderId, ProviderState>>({
  "claude-code": emptyState(),
  codex: emptyState(),
  grok: emptyState(),
  antigravity: emptyState(),
  "opencode-go": emptyState(),
})

export function useAccounts() {
  const userId = ref<string | null>(null)

  function setUserId(id: string | null) {
    userId.value = id
  }

  /**
   * Cache-first load.
   * - Always paint localStorage cache immediately when present.
   * - Network fetch only if cache missing/stale (>2 min) or opts.refresh.
   * - Manual refresh passes refresh=true to the API, which also bypasses the
   *   server's own 2 min usage cache (docs/providers.md § Usage cache).
   */
  async function loadProvider(
    provider: ProviderId,
    opts?: { refresh?: boolean; /** force network even if cache fresh */ forceNetwork?: boolean },
  ) {
    const state = byProvider[provider]
    const force = !!opts?.refresh
    const forceNetwork = !!opts?.forceNetwork || force

    const cached = readAccountsCache(userId.value, provider)
    if (cached) {
      state.data = cached
      state.loading = false
    } else if (!state.data) {
      state.loading = true
    }

    // Within TTL: keep cache, skip network unless forced
    if (!forceNetwork && isAccountsCacheFresh(userId.value, provider)) {
      state.loading = false
      return
    }

    state.error = null
    try {
      const data = await listAccounts(provider, { refresh: force })
      state.data = data
      writeAccountsCache(userId.value, provider, data)
    } catch (e) {
      const msg = e instanceof Error ? e.message : "Failed to load accounts"
      state.error = msg
      // keep cache on failure
    } finally {
      state.loading = false
    }
  }

  async function loadAll(opts?: { refresh?: boolean }) {
    await Promise.all(PROVIDER_IDS.map((p) => loadProvider(p, opts)))
  }

  /**
   * Records what an Edit account save stored on that one row. The whole
   * payload is re-cached with it, so the next cache-first paint shows the new
   * values even if the re-read that follows a rename fails — and a switch alone
   * needs no re-read at all, which would cost an upstream usage round trip to
   * learn fields the write already answered with.
   */
  function setAccountSettings(provider: ProviderId, id: string, settings: AccountSettings) {
    const data = byProvider[provider].data
    const row = data?.accounts.find((a) => a.id === id)
    if (!data || !row) return
    // The server resolves `label` to the custom name while one is set, so a
    // changed or cleared name has to move it too: otherwise the old name
    // stays on the row, and in the cache if the re-read fails.
    if (row.label === row.custom_label) row.label = settings.custom_label
    row.custom_label = settings.custom_label
    row.allow_credits = settings.allow_credits
    row.strip_fast_mode = settings.strip_fast_mode
    row.strip_claude_code_line = settings.strip_claude_code_line
    row.force_cache_ttl_1h = settings.force_cache_ttl_1h
    writeAccountsCache(userId.value, provider, data)
  }

  return {
    byProvider,
    setUserId,
    loadProvider,
    loadAll,
    setAccountSettings,
    CACHE_TTL_MS,
  }
}
