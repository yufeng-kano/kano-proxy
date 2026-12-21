/**
 * Browser storage left behind by features that no longer exist.
 *
 * Earlier builds of the official instance cached a per-user billing snapshot
 * in `localStorage` under this prefix and removed it on sign-out. Billing is
 * gone and nothing reads those entries, so every one of them is removed when
 * the app starts, whoever is signed in. A storage identifier, not a name.
 */
const RETIRED_PREFIXES = ["kano-proxy-cloud:billing:"]

interface KeyedStorage {
  readonly length: number
  key(index: number): string | null
  removeItem(key: string): void
}

/** Removes every entry under a retired prefix and leaves the rest alone. */
export function clearRetiredStorage(storage: KeyedStorage | null): void {
  if (!storage) return
  try {
    const keys: string[] = []
    for (let i = 0; i < storage.length; i++) {
      const key = storage.key(i)
      if (key && RETIRED_PREFIXES.some(prefix => key.startsWith(prefix))) keys.push(key)
    }
    for (const key of keys) storage.removeItem(key)
  } catch {
    /* Storage is optional. */
  }
}

/** The browser's `localStorage`, or `null` where it is missing or blocked. */
export function browserStorage(): Storage | null {
  try {
    return typeof localStorage === "undefined" ? null : localStorage
  } catch {
    return null
  }
}
