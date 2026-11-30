import type { RequestBodyFields } from "@/types"

export const MAX_REQUEST_BODY_BYTES = 16 * 1024
export const SESSION_ID_TEMPLATE_VAR = "{{session_id}}"

export type RequestBodyParseResult =
  | { ok: true; value: RequestBodyFields | null }
  | { ok: false; code: "invalid_json" | "not_object" | "too_large" }

/**
 * Validates the custom request fields textarea text against the same rules as
 * `PATCH /api/providers/:provider/accounts/:id` (docs/auth.md): blank or `{}`
 * clears (`null`), anything else must be a JSON object ≤ 16 KiB serialized.
 */
export function parseRequestBodyDraft(text: string): RequestBodyParseResult {
  const trimmed = text.trim()
  if (!trimmed) return { ok: true, value: null }
  let raw: unknown
  try {
    raw = JSON.parse(trimmed)
  } catch {
    return { ok: false, code: "invalid_json" }
  }
  if (!raw || typeof raw !== "object" || Array.isArray(raw)) {
    return { ok: false, code: "not_object" }
  }
  const obj = raw as RequestBodyFields
  if (Object.keys(obj).length === 0) return { ok: true, value: null }
  const bytes = new TextEncoder().encode(JSON.stringify(obj)).length
  if (bytes > MAX_REQUEST_BODY_BYTES) {
    return { ok: false, code: "too_large" }
  }
  return { ok: true, value: obj }
}

/** Docs page anchor matching the active UI locale. */
export function requestBodyDocsHref(locale: string): string {
  return locale.toLowerCase().startsWith("zh")
    ? "/docs/zh-TW/app/providers#request-body-fields"
    : "/docs/app/providers#request-body-fields"
}
