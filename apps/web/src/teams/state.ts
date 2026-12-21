import { teamCopy as copy } from "../i18n/copy"
import { reactive, ref } from "vue"
import { getTeam, setShareAccess, setShareSharing, type ShareAccess, type TeamShare, type TeamState } from "./client"
import { TEAM_CACHE_TTL, clearTeamCache, readTeamCache, writeTeamCache } from "./cache"

const data = ref<TeamState | null>(null)
const loading = ref(false)
const error = ref("")
/** Per account id, the state a sharing switch write in flight asks for. */
const switching = reactive<Record<string, boolean>>({})
/** Per account id, the line a failed switch write leaves under the switch. */
const switchFailures = reactive<Record<string, string>>({})
/** Per account id, the access an access write in flight asks for. */
const accessing = reactive<Record<string, ShareAccess>>({})
/** Per account id, the line a failed access write leaves under the control. */
const accessFailures = reactive<Record<string, string>>({})
let owner: string | null = null
let generation = 0
/** Counts settled switch writes: a read begun before the latest one may predate it, so its answer is dropped. */
let writes = 0
let fetchedAt = 0
let pending: Promise<void> | null = null
let pendingSince = 0
function storage(): Storage | null {
  try { return typeof localStorage === "undefined" ? null : localStorage } catch { return null }
}
export function useTeam() {
  function setUserId(userId: string | null) {
    if (owner === userId) return
    const cache = storage()
    if (owner && cache) clearTeamCache(cache, owner)
    owner = userId
    generation++
    const saved = userId && cache ? readTeamCache(cache, userId) : null
    data.value = saved?.data ?? null
    error.value = ""
    fetchedAt = saved?.savedAt ?? 0
    pending = null
    loading.value = false
    for (const key of Object.keys(switching)) delete switching[key]
    for (const key of Object.keys(switchFailures)) delete switchFailures[key]
    for (const key of Object.keys(accessing)) delete accessing[key]
    for (const key of Object.keys(accessFailures)) delete accessFailures[key]
  }
  function load(force = false): Promise<void> {
    if (!owner) return Promise.resolve()
    if (pending && pendingSince === writes) return pending
    if (!force && data.value && Date.now() - fetchedAt < TEAM_CACHE_TTL) return Promise.resolve()
    const userId = owner
    const requestGeneration = generation
    const since = writes
    loading.value = true
    error.value = ""
    const read: Promise<void> = getTeam()
      .then(
        result => {
          if (generation !== requestGeneration || since !== writes) return
          data.value = result
          fetchedAt = Date.now()
          const cache = storage()
          if (cache) writeTeamCache(cache, userId, result, fetchedAt)
        },
        e => {
          if (generation === requestGeneration && since === writes) error.value = e instanceof Error ? e.message : copy.loadFailed
        },
      )
      .finally(() => {
        // Only the newest read clears the flags; an older one lands discarded.
        if (pending === read) { loading.value = false; pending = null }
      })
    pending = read
    pendingSince = since
    return read
  }
  /**
   * The sharer's switch (docs/teams.md § Web "The sharing switch"). Each row's
   * write is its own. The answer patches the view, never the cache, and a
   * fresh read that begins after the write follows it. A failure is the row's
   * own line; a 404 resolves with the line for the caller to place, since the
   * share is gone and its row with it.
   */
  function setSharing(accountId: string, label: string, on: boolean): Promise<string> {
    return writeShare(accountId, label, switching, switchFailures, on, () => setShareSharing(accountId, on), on ? copy.turnOnFailed : copy.turnOffFailed)
  }
  /** The sharer's Restricted / Public control, with the switch's write rules. */
  function setAccess(accountId: string, label: string, access: ShareAccess): Promise<string> {
    return writeShare(accountId, label, accessing, accessFailures, access, () => setShareAccess(accountId, access), copy.accessFailed)
  }
  async function writeShare<T>(
    accountId: string,
    label: string,
    inFlight: Record<string, T>,
    failures: Record<string, string>,
    wanted: T,
    write: () => Promise<{ share: TeamShare }>,
    failed: string,
  ): Promise<string> {
    if (!owner || accountId in inFlight) return ""
    const requestGeneration = generation
    inFlight[accountId] = wanted
    delete failures[accountId]
    let gone = ""
    try {
      const { share } = await write()
      if (generation === requestGeneration && data.value) {
        data.value = { ...data.value, shares: data.value.shares.map(row => (row.accountId === accountId ? share : row)) }
      }
    } catch (e) {
      if (generation === requestGeneration) {
        if ((e as { status?: unknown } | null)?.status === 404) gone = copy.shareGone(label)
        else failures[accountId] = failed
      }
    } finally {
      if (generation === requestGeneration) {
        delete inFlight[accountId]
        writes++
        void load(true)
      }
    }
    return gone
  }
  return { data, loading, error, switching, switchFailures, accessing, accessFailures, setUserId, load, setSharing, setAccess }
}
