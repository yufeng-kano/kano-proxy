import { reactive, ref } from "vue"
import { listCliDevices, listCliProviders } from "@/services/api"
import {
  isCliCacheFresh,
  readCliCache,
  writeCliCache,
} from "@/services/cache"
import type { CliDevice, CliProvider, SharedCliProvider } from "@/types"

type CliState = {
  devices: CliDevice[] | null
  providers: CliProvider[] | null
  /** CLI providers teammates share with the viewer (the team pool extension); empty for a user in no team. */
  shared: SharedCliProvider[] | null
  loading: boolean
  error: string | null
}

/**
 * Shared CLI providers a target can reach: a shadowed one is never routed to,
 * since the viewer's own provider of that slug wins.
 */
export function reachableSharedCli(shared: SharedCliProvider[] | null): SharedCliProvider[] {
  return (shared ?? []).filter((s) => !s.shadowed)
}

// Module-level singleton, same pattern as useCustomProviders: state is shared
// across every component that calls this composable.
const state = reactive<CliState>({
  devices: null,
  providers: null,
  shared: null,
  loading: false,
  error: null,
})

// Shared with the state it scopes: the Access page's Devices tab reloads
// through its own call after a rename or revoke and never sets an id, so a
// per-call id would leave that reload out of the signed-in user's cache.
const userId = ref<string | null>(null)

export function useCli() {
  function setUserId(id: string | null) {
    userId.value = id
  }

  /** Cache-first load — paint localStorage immediately, fetch when stale or forced. */
  async function load(opts?: { refresh?: boolean }) {
    const force = !!opts?.refresh
    // A response that lands after a sign-out or account switch belongs to nobody on screen.
    const user = userId.value

    const cached = readCliCache(user)
    if (cached) {
      state.devices = cached.devices
      state.providers = cached.providers
      state.shared = cached.shared ?? null
      state.loading = false
    } else if (!state.devices) {
      state.loading = true
    }

    // An entry written before shared CLI providers existed has no `shared` list: fetch it.
    if (!force && cached?.shared && isCliCacheFresh(user)) {
      state.loading = false
      return
    }

    state.error = null
    try {
      const [devices, { providers, shared }] = await Promise.all([listCliDevices(), listCliProviders()])
      if (userId.value !== user) return
      state.devices = devices
      state.providers = providers
      state.shared = shared
      writeCliCache(user, { devices, providers, shared })
    } catch (e) {
      if (userId.value !== user) return
      state.error = e instanceof Error ? e.message : "Failed to load CLI devices"
      // keep cache on failure
    } finally {
      state.loading = false
    }
  }

  return { state, setUserId, load }
}
