import type { RouteRecordRaw } from "vue-router"
import { legalTitles } from "../i18n/legal"

/**
 * The signed-out pages (docs/public-pages.md § Routes). `public`: no session
 * needed. `bare`: outside the app shell. `restorable: false`: never replayed
 * as the signed-in user's last page. The home page has no title of its own, so
 * its tab reads just the brand. main.ts adds them only when the public site is
 * switched on (VITE_PUBLIC_SITE=true).
 */
export const publicRoutes: RouteRecordRaw[] = [
  { path: "/home", name: "home", component: () => import("./HomePage.vue"), meta: { public: true, bare: true, restorable: false } },
  { path: "/terms", name: "terms", component: () => import("./LegalPage.vue"), props: { page: "terms" }, meta: { title: legalTitles.terms, public: true, bare: true, restorable: false } },
  { path: "/privacy", name: "privacy", component: () => import("./LegalPage.vue"), props: { page: "privacy" }, meta: { title: legalTitles.privacy, public: true, bare: true, restorable: false } },
]
