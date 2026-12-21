import { inject, type Component, type InjectionKey } from "vue"
import type { RouteRecordRaw } from "vue-router"

export interface NavigationItem {
  name: string
  to: string
  label: string
  icon: Component
}

/**
 * An entry in the signed-in shell's account menu, under the user block.
 * Destinations main.ts adds that are about the account rather than about
 * the proxy — the core itself adds none. Same shape as a navigation item.
 */
export type AccountMenuItem = NavigationItem

/**
 * A section main.ts may add to the Settings dialog, after the core's General
 * and Account (docs/admin-ui.md § Settings dialog). The dialog draws the list
 * entry and the heading; `component` renders only the section's groups.
 */
export interface SettingsSection {
  /** The `?settings=` value. A name the core already uses is ignored. */
  name: string
  label: string
  icon: Component
  component: Component
  /** One-shot query keys the section reads (a return from another site), dropped when the dialog closes. */
  clearQuery?: readonly string[]
}

/**
 * Shell chrome main.ts may reshape. Every field defaults to the shell's own
 * layout (docs/admin-ui.md § Layout: the shell); the app passes none.
 */
export interface ShellOptions {
  /**
   * `false` removes the Changelog link, the version badge and the `/changelog`
   * route, and the shell never asks `/api/changelog`. For an instance whose
   * release notes are not written for the people signed in to it.
   */
  changelog?: boolean
  /** Where the Documentation link lives. `"sidebar"` is the default. */
  docs?: "sidebar" | "accountMenu"
}

/** A link in the sign-in page's footer, after Documentation: the operator's terms or privacy notice. */
export interface FooterLink {
  label: string
  href: string
}

/**
 * Props the Providers page passes to `WebExtensions.providerRowAccessory` on each of the
 * viewer's own rows (docs/extensions.md § Web shell).
 */
export interface ProviderRowAccessoryProps {
  /** The builtin provider id, `"custom"` on a custom endpoint card, or `"cli"` on a CLI provider row. */
  provider: string
  /** The `upstream_accounts` row id: the account, a custom endpoint's key row, or a CLI provider's internal row. */
  accountId: string
  /** The row's display name, for accessible names. */
  label: string
}

export interface WebExtensions {
  routes?: RouteRecordRaw[]
  navigation?: readonly NavigationItem[]
  accountMenu?: readonly AccountMenuItem[]
  settingsSections?: readonly SettingsSection[]
  shell?: ShellOptions
  /**
   * Path of a `public` route in `routes`, the landing page. A signed-out
   * visitor on the bare root lands there instead of on sign-in; deep links
   * still go through sign-in (docs/extensions.md § Web shell).
   */
  landing?: string
  loginLinks?: readonly FooterLink[]
  /**
   * The documents a user agrees to on the usage notice page, such as the operator's terms and
   * privacy notice. The checkbox then reads "… and agree to the <links>" (docs/extensions.md
   * § Web shell). A build with the public site off has none.
   */
  noticeTerms?: readonly FooterLink[]
  /**
   * Rendered under the tags line of each of the viewer's own account rows, custom endpoint
   * cards and CLI provider rows on the Providers page, outside the section's edit gate; never
   * on a shared row (docs/admin-ui.md § Providers page). It gets `ProviderRowAccessoryProps` and
   * renders nothing for a row it has nothing to say about.
   */
  providerRowAccessory?: Component<ProviderRowAccessoryProps>
}

export const webExtensionsKey: InjectionKey<WebExtensions> = Symbol("webExtensions")
export function useWebExtensions(): WebExtensions {
  return inject(webExtensionsKey, {})
}
