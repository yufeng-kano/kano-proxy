import { watch } from "vue"
import type { RouteRecordRaw } from "vue-router"
import { createWebApp } from "./bootstrap"
import type { WebExtensions } from "./extensions"
import { useAuth } from "./composables/useAuth"
import { PUBLIC_SITE } from "./config/operator"
import { connectCopy, publicCopy, teamCopy } from "./i18n/copy"
import { legalTitles } from "./i18n/legal"
import { publicRoutes } from "./public/routes"
import { browserStorage, clearRetiredStorage } from "./services/retiredStorage"
import HomeIcon from "./public/HomeIcon.vue"
import TeamIcon from "./teams/TeamIcon.vue"
import ProviderSharingLine from "./teams/ProviderSharingLine.vue"
import { useTeam } from "./teams/state"

// Storage of features that no longer exist goes before anything reads it.
clearRetiredStorage(browserStorage())

// The team state is per user: it follows the signed-in user id, so a sign-out
// or an account switch never shows the previous user's team.
const { user } = useAuth()
const { setUserId: setTeamUserId } = useTeam()
watch(() => user.value?.id ?? null, id => setTeamUserId(id), { immediate: true, flush: "sync" })

// Always part of the app:
//
// Team is a destination of the proxy itself (shared upstream accounts, with
// limits per member), so it belongs in the sidebar (docs/teams.md § Web). The
// sharer's own rows on the Providers page carry the same sharing switch,
// through the core's Providers-row slot, so a share can be turned off where
// the account lives. A user in no team sees an empty Team page and no switch.
//
// /connect/authorize is where a first-party app sends the browser for a key
// (docs/app-connect.md): bare like the core's CLI authorize view, and never
// restored as the last route because it means nothing without its query. The
// server answers it as unavailable unless CONNECT_APPS_JSON lists an app.
const routes: RouteRecordRaw[] = [
  { path: "/team", name: "team", component: () => import("./pages/TeamPage.vue"), meta: { title: teamCopy.title } },
  { path: "/connect/authorize", name: "connect-authorize", component: () => import("./pages/ConnectAuthorizePage.vue"), meta: { title: connectCopy.title, bare: true, restorable: false } },
]
const extensions: WebExtensions = {
  routes,
  navigation: [
    { name: "team", to: "/team", label: teamCopy.title, icon: TeamIcon },
  ],
  providerRowAccessory: ProviderSharingLine,
}

// Only with the public site switched on (VITE_PUBLIC_SITE=true,
// docs/public-pages.md): the home page and the operator's Terms of Service and
// Privacy Notice. A bare visit to the root lands on the home page, the sign-in
// footer links the two documents, the usage notice checkbox names them, and
// the account menu leads back home. The documents' dates are TERMS_DATE in the
// server binary, which asks everyone again when either changes; the server
// passes it only when PUBLIC_SITE is on as well.
if (PUBLIC_SITE) {
  const documents = [
    { label: legalTitles.terms, href: "/terms" },
    { label: legalTitles.privacy, href: "/privacy" },
  ]
  routes.push(...publicRoutes)
  extensions.landing = "/home"
  extensions.loginLinks = documents
  extensions.noticeTerms = documents
  extensions.accountMenu = [{ name: "home", to: "/home", label: publicCopy.homePage, icon: HomeIcon }]
}

createWebApp(extensions).app.mount("#app")
