import { createRouter, createWebHistory, type RouteRecordRaw, type RouterHistory } from "vue-router"
import { takeLoginRedirect, useAuth } from "@/composables/useAuth"
import { readPrefs, setLastPath } from "@/services/prefs"
import { SITE } from "@/config/site"
import { useI18n, type MessageKey } from "@/i18n"

/**
 * Paths the app itself lands on rather than the user choosing them — a
 * restore onto one of these would be a no-op at best and a redirect loop at
 * worst, so they are never recorded as "where the user was".
 */
// /cli/authorize carries its request id in the query, which lastPath does not
// keep — a restore onto the bare path could only show "request missing".
// Any route, including one main.ts adds, opts out the same way with
// `meta: { restorable: false }` (docs/admin-ui.md § View preferences).
const NON_RESTORABLE = new Set(["/", "/login", "/cli/authorize"])

export interface RouterOptions {
  /** `false` leaves `/changelog` out, so it falls through to the catch-all (ShellOptions.changelog). */
  changelog?: boolean
  /** Where a signed-out visitor on the bare root goes instead of login (WebExtensions.landing). */
  landing?: string
  history?: RouterHistory
}

export function createAppRouter(extraRoutes: RouteRecordRaw[] = [], options: RouterOptions = {}) {
  const history = options.history ?? createWebHistory()
  const router = createRouter({
    history,
    /**
     * The shell's content region is the scroll container, not the document, so
     * the router's own scroll handling has nothing to move here. In-session
     * back/forward and the cross-session restore are both handled by
     * useScrollRestore against that element.
     */
    scrollBehavior() {
      return false
    },
    routes: [
      {
        path: "/",
        redirect: "/overview",
      },
      {
        path: "/login",
        name: "login",
        component: () => import("@/pages/LoginPage.vue"),
        meta: { public: true, titleKey: "login.signIn" },
      },
      {
        // The usage notice a signed-in user accepts before any other page
        // (docs/admin-ui.md § Usage notice page). Bare like sign-in, and never
        // restored: it means nothing once accepted.
        path: "/notice",
        name: "notice",
        component: () => import("@/pages/NoticePage.vue"),
        meta: { bare: true, restorable: false, titleKey: "notice.title" },
      },
      {
        path: "/overview",
        name: "overview",
        component: () => import("@/pages/OverviewPage.vue"),
        meta: { titleKey: "nav.overview" },
      },
      {
        path: "/logs",
        name: "logs",
        component: () => import("@/pages/LogsPage.vue"),
        meta: { titleKey: "nav.logs" },
      },
      {
        path: "/providers",
        name: "providers",
        component: () => import("@/pages/ProvidersPage.vue"),
        meta: { titleKey: "nav.providers" },
      },
      {
        path: "/groups",
        name: "groups",
        component: () => import("@/pages/GroupsPage.vue"),
        meta: { titleKey: "nav.groups" },
      },
      {
        path: "/remote-control",
        name: "remote-control",
        component: () => import("@/pages/RemoteControlPage.vue"),
        meta: { titleKey: "nav.remoteControl" },
      },
      {
        // The authorize view a `kano-proxy login` login lands on (docs/cli.md).
        // Session-gated like every non-public route — the guard redirects
        // through login and back, query string intact. `bare`: rendered outside
        // the shell — a blank page with one centered card (docs/admin-ui.md
        // § CLI authorize view).
        path: "/cli/authorize",
        name: "cli-authorize",
        component: () => import("@/pages/CliAuthorizePage.vue"),
        meta: { bare: true, titleKey: "cli.authorize.title" },
      },
      {
        // Keys, CLI devices and the connection details — the user's
        // credentials in one place (docs/admin-ui.md § Access page).
        path: "/access",
        name: "access",
        component: () => import("@/pages/AccessPage.vue"),
        meta: { titleKey: "nav.access" },
      },
      {
        path: "/models",
        name: "models",
        component: () => import("@/pages/ModelsPage.vue"),
        meta: { titleKey: "nav.models" },
      },
      ...(options.changelog === false
        ? []
        : [
            {
              path: "/changelog",
              name: "changelog",
              component: () => import("@/pages/ChangelogPage.vue"),
              meta: { titleKey: "nav.changelog" },
            } satisfies RouteRecordRaw,
          ]),
      ...extraRoutes,
      {
        path: "/:pathMatch(.*)*",
        redirect: "/overview",
      },
    ],
  })

  /**
   * True only for the very first navigation of a page load — the one moment a
   * persisted route may be replayed. Every later navigation is the user's own
   * click and must be left alone.
   */
  let isBootNavigation = true

  /**
   * The URL the browser actually loaded, captured before any redirect rewrites
   * it. The guard below can't read this off `to`: "/" redirects to /overview
   * *before* the guard runs, so by then a bare "/" and an explicit "/overview"
   * look identical — and replaying a stored route over an explicit /overview
   * would mean the user can never navigate there.
   */
  const entryPath = typeof window === "undefined" ? "/" : window.location.pathname

  router.beforeEach(async (to) => {
    const { ensureSession, isAuthenticated, noticeRequired } = useAuth()
    await ensureSession()
    const isBoot = isBootNavigation
    isBootNavigation = false

    if (to.meta.public) {
      if (isAuthenticated.value && to.name === "login") {
        // Signed in again elsewhere since this page was sent here: go where it was going.
        const target = typeof to.query.redirect === "string" && to.query.redirect.startsWith("/") ? to.query.redirect : "/overview"
        // A redirect back onto /login would loop.
        return router.resolve(target).name === "login" ? { name: "overview" } : target
      }
      return true
    }

    if (!isAuthenticated.value) {
      // The bare root is a visit with no destination in mind, so main.ts may
      // meet it with a landing page. Any other path is a deep link: sign in
      // first, then come back to it.
      if (options.landing && isBoot && entryPath === "/") return options.landing
      return { name: "login", query: { redirect: to.fullPath } }
    }

    // The usage notice comes before every other page. Where the user was going
    // waits in `?redirect=` — including a sign-in that started from a deep link
    // (the CLI authorize view), which would otherwise be lost here.
    if (noticeRequired.value) {
      if (to.name === "notice") return true
      const stashed = isBoot && entryPath === "/" ? takeLoginRedirect() : null
      return { name: "notice", query: { redirect: stashed ?? to.fullPath } }
    }
    if (to.name === "notice") {
      const target = typeof to.query.redirect === "string" && to.query.redirect.startsWith("/") ? to.query.redirect : "/"
      // A redirect back onto /notice would loop.
      return router.resolve(target).name === "notice" ? "/" : target
    }

    // A sign-in that started from a guarded deep link (e.g. the CLI authorize
    // view) comes back through the OAuth callback on the bare root — finish the
    // journey the guard started. Checked before the lastPath restore so the
    // deliberate destination outranks the habitual one; the auth guard above
    // already ran, so this can never skip login.
    if (isBoot && entryPath === "/") {
      const stashed = takeLoginRedirect()
      if (stashed && stashed !== to.fullPath) return stashed
    }

    // Restore the last visited page — but only when the browser landed on the
    // bare app root, never when the user typed or bookmarked a specific URL
    // (including /overview itself). Runs after the auth check above, so a
    // persisted path can't skip login. A route deleted since it was stored
    // falls through the catch-all to /overview.
    if (isBoot && entryPath === "/" && !to.query.redirect) {
      const saved = readPrefs().lastPath
      // A pref written before the route opted out must not replay it either.
      if (saved && saved !== to.path && !NON_RESTORABLE.has(saved) && router.resolve(saved).meta.restorable !== false) {
        return saved
      }
    }

    return true
  })

  router.afterEach((to) => {
    if (!NON_RESTORABLE.has(to.path) && to.meta.restorable !== false) setLastPath(to.path)
    // "<page> · <site>" so tabs and history are readable; the static <title> in
    // index.html is only the pre-boot value (docs/admin-ui.md § Pages).
    const key = to.meta.titleKey as MessageKey | undefined
    const title = key ? useI18n().t(key) : to.meta.title as string | undefined
    document.title = title ? `${title} · ${SITE.name}` : SITE.name
  })

  return router
}
