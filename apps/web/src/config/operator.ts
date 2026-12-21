import type { Operator } from "@/i18n/legal"

/**
 * Who operates this instance, for the public pages (docs/public-pages.md):
 * deployment configuration from VITE_OPERATOR_BRAND and
 * VITE_OPERATOR_LEGAL_NAME, never written into the source. The build refuses
 * to switch the public site on without both (vite.config.ts), so the pages
 * that read this only exist when they are set.
 */
export const OPERATOR: Operator = {
  brand: import.meta.env.VITE_OPERATOR_BRAND?.trim() ?? "",
  legalName: import.meta.env.VITE_OPERATOR_LEGAL_NAME?.trim() ?? "",
}

/** `VITE_PUBLIC_SITE=true`: the home page, Terms of Service and Privacy Notice are part of this build. */
export const PUBLIC_SITE = import.meta.env.VITE_PUBLIC_SITE === "true"
