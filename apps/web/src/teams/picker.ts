/**
 * The stepped limit picker's state machine (docs/teams.md § Limits).
 *
 * Three questions in order — what the limit covers, which target, how much —
 * with a Back that unwinds exactly one of them. Kept out of the component so
 * the transitions can be tested without a DOM, and so "one model of an
 * account" can hold two answers (account, then model) inside one step.
 */
import { computed, ref } from "vue"
import { parseScope, formatScope, type LimitInterval, type LimitKind, type LimitScope, type TeamLimitInput, type TeamShare } from "./client"

type PickerStep = "cover" | "target" | "amount"

/** Step 1's four answers, in the order they are offered: all of them inside the viewer's own pool. */
export const COVERS = ["pool", "provider", "account", "model"] as const
export type LimitCover = (typeof COVERS)[number]

/**
 * What the operator typed in the empty-catalog fallback, reduced to the bare
 * upstream model the scope stores (docs/teams.md § Limits). A catalog id is
 * `<provider>/<model>`, so the account's own provider prefix is dropped;
 * anything else with a slash is rejected rather than saved as a scope the
 * server can never match against an attempt.
 */
export function normalizeUpstreamModel(raw: string, provider: string): string | null {
  let value = raw.trim()
  if (provider && value.startsWith(`${provider}/`)) value = value.slice(provider.length + 1)
  return value && !value.includes("/") ? value : null
}

/**
 * Whether a cover has anything to point at. Every cover but the whole pool
 * narrows down to one of the viewer's shares, so a viewer who shares nothing
 * must not be offered them: the target question would open on an empty list
 * with no way forward.
 */
export function coverHasTarget(cover: LimitCover, shares: readonly { kind?: string }[]): boolean {
  if (cover === "pool") return true
  // A provider scope names a builtin provider; shared endpoints and CLI providers alone offer none.
  if (cover === "provider") return shares.some(share => share.kind !== "endpoint" && share.kind !== "cli")
  return shares.length > 0
}

/**
 * The row step 3 describes, or null while the ceiling is missing or unusable
 * (which is what disables Add). Shared by member limits and share caps: a cap
 * is the same row with a `share:` scope.
 */
export function limitDraft(scope: string, kind: LimitKind, interval: LimitInterval, ceilingText: string, initial?: Pick<TeamLimitInput, "id" | "revision" | "kind">): TeamLimitInput | null {
  // Unlimited asks nothing further: the server stores it as `total` with a zero ceiling.
  if (kind === "unlimited") return { scope, kind: "unlimited", interval: "total", ceiling: 0 }
  const raw = ceilingText.trim()
  if (!raw) return null
  const value = Number(raw)
  if (!Number.isFinite(value) || value < 0) return null
  // A requests ceiling counts whole attempts; the server rejects a fraction.
  if (kind === "requests" && !Number.isInteger(value)) return null
  // A stored row's kind is immutable (docs/teams.md § Editing and resets):
  // another kind is a new row, so it must not carry the old row's id.
  const same = initial?.id && initial.kind === kind
  return { scope, kind, interval, ceiling: value, ...(same ? { id: initial.id, revision: initial.revision } : {}) }
}

/**
 * Step 2's targets for one member (docs/teams.md § Web, Member limits): the
 * viewer's own shares only, since a limit lives in its writer's pool. An
 * endpoint the member shadows with a provider of their own carries that note.
 * A provider scope names a builtin provider, so only those the viewer shares
 * are offered: a custom slug is one endpoint, limited through its account.
 */
export function pickerTargets(shares: TeamShare[], memberUserId: string) {
  const mine = shares.filter(share => share.mine)
  return {
    providers: [...new Set(mine.filter(share => share.kind === "account").map(share => share.provider))],
    accounts: mine.map(share => ({ share, shadowed: !!share.shadowedFor?.includes(memberUserId) })),
  }
}

/** `viewerId` is the pool's sharer: the editor writes only `pool:<viewerId>` scopes and their own accounts. */
export function useLimitPicker(viewerId: string, initial?: TeamLimitInput) {
  const step = ref<PickerStep>("cover")
  const cover = ref<LimitCover>("pool")
  const provider = ref("")
  const accountId = ref("")
  const model = ref("")
  // A fresh row starts as estimated spend per week — what the operator sets
  // most; requests per month is a second click away (docs/teams.md § Web).
  const kind = ref<LimitKind>("usd")
  const interval = ref<LimitInterval>("weekly")
  /** Text, not a number: a half-typed ceiling has to be representable. */
  const ceiling = ref("")

  if (initial) {
    const parsed = parseScope(initial.scope)
    if (parsed) {
      cover.value = parsed.type === "poolProvider" ? "provider" : parsed.type
      if (parsed.type === "poolProvider") provider.value = parsed.provider
      if (parsed.type === "account" || parsed.type === "model") accountId.value = parsed.accountId
      if (parsed.type === "model") model.value = parsed.upstreamModel
      kind.value = initial.kind
      // An unlimited row holds no window or ceiling to start from; turning it
      // into a counted kind begins at the fresh row's defaults.
      if (initial.kind !== "unlimited") { interval.value = initial.interval; ceiling.value = String(initial.ceiling) }
      step.value = "amount"
    }
  }

  /** A new answer to step 1 invalidates every target picked under the old one. */
  function chooseCover(next: LimitCover) {
    cover.value = next
    provider.value = ""
    accountId.value = ""
    model.value = ""
    step.value = next === "pool" ? "amount" : "target"
  }

  function chooseProvider(next: string) {
    provider.value = next
    step.value = "amount"
  }

  /** For "one model of an account" this is the first half of step 2, not its end. */
  function chooseAccount(next: string) {
    accountId.value = next
    model.value = ""
    if (cover.value === "account") step.value = "amount"
  }

  function chooseModel(next: string) {
    model.value = next
    step.value = "amount"
  }

  /**
   * Unwinds exactly one answer and clears every answer taken under it, so a
   * step is never re-asked while a stale answer to it is still held.
   */
  function back() {
    if (step.value === "amount") {
      if (cover.value === "pool") {
        step.value = "cover"
        return
      }
      // The target that led here is the answer being retaken; a model keeps
      // the account it was picked on, which is the answer above it.
      if (cover.value === "model") model.value = ""
      else if (cover.value === "account") accountId.value = ""
      else provider.value = ""
      step.value = "target"
      return
    }
    if (step.value !== "target") return
    if (cover.value === "model" && accountId.value) {
      accountId.value = ""
      model.value = ""
      return
    }
    provider.value = ""
    accountId.value = ""
    model.value = ""
    step.value = "cover"
  }

  const scope = computed<LimitScope | null>(() => {
    switch (cover.value) {
      case "pool":
        return { type: "pool", sharer: viewerId }
      case "provider":
        return provider.value ? { type: "poolProvider", sharer: viewerId, provider: provider.value } : null
      case "account":
        return accountId.value ? { type: "account", accountId: accountId.value } : null
      case "model":
        return accountId.value && model.value.trim() ? { type: "model", accountId: accountId.value, upstreamModel: model.value.trim() } : null
    }
  })

  /** Null while the ceiling is missing or unusable, which is what disables Add. */
  const draft = computed<TeamLimitInput | null>(() => (scope.value ? limitDraft(formatScope(scope.value), kind.value, interval.value, ceiling.value, initial) : null))

  return { step, cover, provider, accountId, model, kind, interval, ceiling, scope, draft, chooseCover, chooseProvider, chooseAccount, chooseModel, back }
}
