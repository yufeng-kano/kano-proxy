/// <reference types="vite/client" />

/** Merges with Vite's built-in env keys (MODE, DEV, PROD, …). */
interface ImportMetaEnv {
  /** Origin of the API server. Unset/empty = same-origin (production deploy). */
  readonly VITE_API_ORIGIN?: string
  /** Contact address shown in the public footer. */
  readonly VITE_CONTACT_EMAIL?: string
  /** `"true"` adds the home page, Terms of Service and Privacy Notice (docs/public-pages.md). Off by default. */
  readonly VITE_PUBLIC_SITE?: string
  /** The operator's brand on the public pages. Required when VITE_PUBLIC_SITE is "true". */
  readonly VITE_OPERATOR_BRAND?: string
  /** The operator's legal name on the public pages. Required when VITE_PUBLIC_SITE is "true". */
  readonly VITE_OPERATOR_LEGAL_NAME?: string
}

declare module "*.vue" {
  import type { DefineComponent } from "vue"
  const component: DefineComponent<object, object, unknown>
  export default component
}
