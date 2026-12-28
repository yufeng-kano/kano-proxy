/**
 * What a model group's targets can run on: every provider the viewer can reach
 * and the accounts behind each (docs/admin-ui.md § Groups page). One instance
 * per open dialog, handed to its parts, so each provider's accounts are asked
 * for once.
 */
import { computed } from "vue"
import { useAccounts } from "@/composables/useAccounts"
import { useAuth } from "@/composables/useAuth"
import { reachableSharedCli, useCli } from "@/composables/useCli"
import { reachableShared, useCustomProviders } from "@/composables/useCustomProviders"
import { PROVIDER_NAME_KEY, useI18n } from "@/i18n"
import { asBuiltin, prefixOf } from "@/services/groupTargets"
import { PROVIDERS, type ModelGroupTarget, type ProviderAccount, type ProviderId } from "@/types"

/**
 * One account a target can run on, named the way the user named it. `pin` is
 * false for a shared endpoint, whose one key the unpinned target already means
 * (docs/providers.md § Model groups).
 */
type AccountOption = { id: string; label: string; pin: boolean }

/** The user's own name wins, then the upstream identity, then a short id. */
export function accountName(account: ProviderAccount): string {
  return account.custom_label || account.label || account.id.slice(0, 8)
}

export type TargetAccounts = ReturnType<typeof useTargetAccounts>

export function useTargetAccounts() {
  const { t } = useI18n()
  const { user } = useAuth()
  const accounts = useAccounts()
  const customProviders = useCustomProviders()
  const cli = useCli()

  // The caches are read by user.
  const userId = user.value?.id ?? null
  accounts.setUserId(userId)
  customProviders.setUserId(userId)
  cli.setUserId(userId)

  /**
   * Endpoints other users share with the viewer that a target can reach: a
   * shadowed one is never routed to, so offering it would add a dead target.
   */
  const sharedTargets = computed(() => reachableShared(customProviders.state.shared))

  /** The same for CLI providers shared with the viewer. */
  const sharedCliTargets = computed(() => reachableSharedCli(cli.state.shared))

  /** Every prefix a target may carry: builtins in declared order, then custom endpoints, CLI providers, and what teammates share (docs/cli.md). */
  const providers = computed(() => [
    ...PROVIDERS.map((p) => ({ id: p.id as string, label: t(PROVIDER_NAME_KEY[p.id]) })),
    ...(customProviders.state.data ?? []).map((cp) => ({ id: cp.slug, label: cp.name })),
    ...(cli.state.providers ?? []).map((cp) => ({ id: cp.slug, label: cp.name })),
    ...sharedTargets.value.map((sp) => ({ id: sp.slug, label: sp.name })),
    ...sharedCliTargets.value.map((sp) => ({ id: sp.slug, label: sp.name })),
  ])

  /** A name and who shares it, on one line: a native option holds nothing richer. */
  function sharedName(label: string, owner: string): string {
    return `${label} · ${t("providers.account.shared", { owner })}`
  }

  /**
   * The accounts behind a provider key. A builtin's are its accounts in pool
   * order, the rows teammates share with the viewer among them; every other
   * provider is one key, so it has one entry.
   */
  function accountsFor(providerKey: string): AccountOption[] {
    const builtin = asBuiltin(providerKey)
    if (builtin) {
      return (accounts.byProvider[builtin].data?.accounts ?? []).map((a) => ({
        id: a.id,
        label: a.share ? sharedName(accountName(a), a.share.ownerLabel) : accountName(a),
        pin: true,
      }))
    }
    const own =
      (customProviders.state.data ?? []).find((cp) => cp.slug === providerKey) ??
      (cli.state.providers ?? []).find((cp) => cp.slug === providerKey)
    if (own?.account_id) return [{ id: own.account_id, label: own.name, pin: true }]
    const shared =
      sharedTargets.value.find((sp) => sp.slug === providerKey) ??
      sharedCliTargets.value.find((sp) => sp.slug === providerKey)
    if (shared) {
      return [
        { id: shared.account_id, label: sharedName(shared.name, shared.share.ownerLabel), pin: false },
      ]
    }
    return []
  }

  /**
   * What a pinned target's account is called right now. The loaded accounts win over
   * `account_label`: the label is what the *last read* resolved, and they are
   * live — it also names an account the server had no label for at all, which
   * would otherwise read as removed. `null` only when nothing knows it any more.
   */
  function pinnedLabel(target: ModelGroupTarget): string | null {
    if (!target.account_id) return null
    const known = accountsFor(prefixOf(target.model)).find((a) => a.id === target.account_id)
    return known ? known.label : target.account_label
  }

  /**
   * A pin whose account no longer resolves: neither the provider's accounts nor the
   * server's read-time label knows it (docs/auth.md § Model groups). It was
   * removed, or a share was turned off or withdrawn. The target is skipped at
   * request time, so the row warns and offers a re-pick; saving keeps the pin
   * as it is, so a share turned back on routes through it again.
   */
  function isMissingAccount(target: ModelGroupTarget): boolean {
    return !!target.account_id && !pinnedLabel(target)
  }

  const requestedProviders = new Set<ProviderId>()

  /**
   * Accounts are fetched per provider, once, and only for a provider the user
   * actually meets — the composables are cache-first, so a recent visit to
   * Providers costs nothing here.
   */
  function ensureAccounts(providerKey: string) {
    const builtin = asBuiltin(providerKey)
    if (!builtin || requestedProviders.has(builtin)) return
    requestedProviders.add(builtin)
    void accounts.loadProvider(builtin)
  }

  /** Why a builtin has no accounts to show yet: still loading, or the load failed. */
  function loadNote(providerKey: string): string | null {
    const builtin = asBuiltin(providerKey)
    if (!builtin || accounts.byProvider[builtin].data) return null
    return accounts.byProvider[builtin].error
      ? t("providers.error.load", { provider: t(PROVIDER_NAME_KEY[builtin]) })
      : t("app.loading")
  }

  /**
   * The accounts the MCP select offers: the viewer's own Claude Code rows only. A row shared
   * with them is never offered — its connectors are the sharer's own mail and files
   * (docs/mcp-connectors.md).
   */
  const mcpAccounts = computed(() =>
    (accounts.byProvider["claude-code"].data?.accounts ?? []).filter((a) => !a.share),
  )

  void customProviders.load()
  void cli.load()

  return { providers, mcpAccounts, accountsFor, pinnedLabel, isMissingAccount, ensureAccounts, loadNote }
}
