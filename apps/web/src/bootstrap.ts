import { createApp } from "vue"
import App from "./App.vue"
import { detectLocale, setLocale } from "./i18n"
import { createAppRouter } from "./router"
import { attachBackLayers, listenForBack } from "./services/backLayers"
import { initTheme } from "./services/theme"
import { webExtensionsKey, type WebExtensions } from "./extensions"
import "./styles.css"

/** Creates an unmounted app so the web app's main.ts can compose it before mounting. */
export function createWebApp(extensions: WebExtensions = {}) {
  setLocale(detectLocale())
  initTheme()
  listenForBack()
  const router = createAppRouter(extensions.routes, {
    changelog: extensions.shell?.changelog !== false,
    landing: extensions.landing,
  })
  attachBackLayers(router)
  const app = createApp(App).provide(webExtensionsKey, extensions).use(router)
  return { app, router }
}
