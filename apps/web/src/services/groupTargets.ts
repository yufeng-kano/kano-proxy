/**
 * The group dialog's working copy of a group's models, and what a target id says
 * about itself (docs/admin-ui.md § Groups page).
 */
import { PROVIDER_IDS, type ModelGroupTarget, type ProviderId } from "@/types"

/**
 * Rows carry a `uid` the group itself never has: list and target rows are
 * keyed by it, so renames and re-pins edit the row in place instead of
 * replacing it — and take the control the user is holding down with them.
 */
export type TargetRow = ModelGroupTarget & { uid: number }
/** `autoName` is the name a pick filled in, so undoing that pick can take it back. */
export type ModelRow = { uid: number; name: string; targets: TargetRow[]; autoName?: string }

let nextUid = 0

export function toTargetRow(target: ModelGroupTarget): TargetRow {
  return { ...target, uid: nextUid++ }
}

export function toModelRow(model: { name: string; targets: ModelGroupTarget[] }): ModelRow {
  return { uid: nextUid++, name: model.name, targets: model.targets.map(toTargetRow) }
}

/**
 * A target's shape, mirroring the server's `split_model_id`: a prefix and an
 * upstream id either side of the first "/", both non-empty. The upstream half
 * may itself contain further slashes.
 */
export function isTargetId(value: string): boolean {
  const slash = value.indexOf("/")
  return slash > 0 && slash < value.length - 1
}

/** Text before the first "/" — a builtin provider id, or a custom slug. */
export function prefixOf(model: string): string {
  const slash = model.indexOf("/")
  return slash === -1 ? "" : model.slice(0, slash)
}

/** The builtin behind a provider key, or null when it is a custom endpoint's slug. */
export function asBuiltin(key: string): ProviderId | null {
  return PROVIDER_IDS.includes(key as ProviderId) ? (key as ProviderId) : null
}

/**
 * Identity the server dedupes on: model *and* account together, within one
 * group model. The separator is a NUL — never legal inside a model id or an
 * account id — written as an escape so this file stays plain text, exactly as
 * the server writes it.
 */
export function identityOf(target: { model: string; account_id: string | null }): string {
  return `${target.model}\u0000${target.account_id ?? ""}`
}
