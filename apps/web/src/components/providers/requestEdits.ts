/**
 * The per-account request-edit values (`strip_fast_mode`,
 * `strip_claude_code_line`, `force_cache_ttl_1h`, `request_body`) and the diff
 * a dialog writes (`docs/providers.md` § Request edits).
 *
 * Kept out of the components so the one rule that is easy to get wrong — send
 * only what changed, and never send a switch the format does not offer — is
 * testable without a DOM.
 */
import type { RequestBodyFields, RequestEdits } from "@/types"

/** Which switches the provider's format offers. */
export type RequestEditAvailability = {
  /** Whether the provider forwards fast mode at all (every custom endpoint and CLI provider does). */
  fastMode: boolean
  /** Anthropic-format endpoints and CLI providers only; others never read cache markers. */
  cache: boolean
}

/** A copy of the four stored values — the baseline a dialog diffs against. */
export function requestEditSnapshot(source: {
  strip_fast_mode: boolean
  strip_claude_code_line: boolean
  force_cache_ttl_1h: boolean
  request_body: RequestBodyFields | null
}): RequestEdits {
  return {
    strip_fast_mode: source.strip_fast_mode,
    strip_claude_code_line: source.strip_claude_code_line,
    force_cache_ttl_1h: source.force_cache_ttl_1h,
    request_body: source.request_body,
  }
}

/** Canonical form for comparison; `null` and `{}` are both "no fields". */
function canonicalBody(body: RequestBodyFields | null): string {
  if (!body || Object.keys(body).length === 0) return ""
  return JSON.stringify(body)
}

/**
 * Only the fields that differ travel. A switch the format does not offer is
 * never sent, even if its value differs — the two sides disagree only because
 * the control was hidden, and a write would store a setting the user cannot
 * see or undo.
 */
export function requestEditsPatch(
  before: RequestEdits,
  after: RequestEdits,
  availability: RequestEditAvailability,
): Partial<RequestEdits> {
  const patch: Partial<RequestEdits> = {}
  if (availability.fastMode && before.strip_fast_mode !== after.strip_fast_mode) {
    patch.strip_fast_mode = after.strip_fast_mode
  }
  if (before.strip_claude_code_line !== after.strip_claude_code_line) {
    patch.strip_claude_code_line = after.strip_claude_code_line
  }
  if (availability.cache && before.force_cache_ttl_1h !== after.force_cache_ttl_1h) {
    patch.force_cache_ttl_1h = after.force_cache_ttl_1h
  }
  if (canonicalBody(before.request_body) !== canonicalBody(after.request_body)) {
    patch.request_body = after.request_body
  }
  return patch
}
