import { defineConfig, loadEnv, type Plugin } from "vite"
import vue from "@vitejs/plugin-vue"
import { fileURLToPath, URL } from "node:url"
import { en as coreCopy } from "./src/i18n/en"
import { PROVIDERS } from "./src/types"
import type { Operator } from "./src/i18n/legal"
import { renderInto, staticPages } from "./src/public/static-pages"

const apiTarget = "http://127.0.0.1:8787"

/**
 * home.html, terms.html and privacy.html beside index.html: the same shell
 * with that page's copy as plain HTML, for clients that do not run JavaScript
 * (docs/public-pages.md § Without JavaScript). `post`, so the shell already
 * carries the built script and style tags. Only in a build with the public
 * site switched on.
 */
function publicStaticPages(operator: Operator, contact: string): Plugin {
  return {
    name: "kano-proxy-public-static-pages",
    apply: "build",
    enforce: "post",
    generateBundle(_options, bundle) {
      const index = bundle["index.html"]
      if (index?.type !== "asset") return this.error("index.html is not in the bundle")
      const shell = String(index.source)
      const site = /<title>([^<]*)<\/title>/.exec(shell)?.[1] ?? this.error("index.html has no <title>")
      const core = {
        pitchTitle: coreCopy["login.pitch.title"],
        pitchBody: coreCopy["login.pitch.body"],
        providers: PROVIDERS.map(p => ({
          name: coreCopy[`provider.${p.id}.name` as keyof typeof coreCopy] as string,
          blurb: coreCopy[`provider.${p.id}.blurb` as keyof typeof coreCopy] as string,
        })),
      }
      for (const page of staticPages(site, core, operator, contact)) {
        this.emitFile({ type: "asset", fileName: page.file, source: renderInto(shell, page) })
      }
    },
  }
}

/**
 * The public site switch (docs/public-pages.md): VITE_PUBLIC_SITE from the
 * .env files or the process environment (the web image maps the PUBLIC_SITE
 * build argument onto it). Off unless it is exactly "true"; any value other
 * than true, false or empty stops the build, and so does a switched-on site
 * without the operator's names and contact address.
 */
function publicSite(env: Record<string, string>): { operator: Operator; contact: string } | null {
  const value = env.VITE_PUBLIC_SITE ?? ""
  if (value !== "" && value !== "true" && value !== "false") {
    throw new Error(`VITE_PUBLIC_SITE must be "true", "false" or empty, not ${JSON.stringify(value)}`)
  }
  if (value !== "true") return null
  const read = (name: string) => env[name]?.trim() ?? ""
  const missing = ["VITE_OPERATOR_BRAND", "VITE_OPERATOR_LEGAL_NAME", "VITE_CONTACT_EMAIL"].filter(name => !read(name))
  if (missing.length) {
    throw new Error(`VITE_PUBLIC_SITE is "true" but ${missing.join(", ")} ${missing.length === 1 ? "is" : "are"} not set: the public pages name the operator and a contact address`)
  }
  return {
    operator: { brand: read("VITE_OPERATOR_BRAND"), legalName: read("VITE_OPERATOR_LEGAL_NAME") },
    contact: read("VITE_CONTACT_EMAIL"),
  }
}

export default defineConfig(({ mode }) => {
  const site = publicSite(loadEnv(mode, fileURLToPath(new URL(".", import.meta.url)), "VITE_"))
  return {
    plugins: [vue(), ...(site ? [publicStaticPages(site.operator, site.contact)] : [])],
    resolve: {
      alias: {
        "@": fileURLToPath(new URL("./src", import.meta.url)),
      },
    },
    server: {
      // Bind IPv4 loopback explicitly: Node may resolve `localhost` to ::1 only,
      // which makes http://127.0.0.1:5173 refuse connections.
      host: "127.0.0.1",
      port: 5173,
      proxy: {
        "/api": { target: apiTarget, changeOrigin: true, ws: true },
        "/openai": { target: apiTarget, changeOrigin: true },
        "/anthropic": { target: apiTarget, changeOrigin: true },
        "/health": { target: apiTarget, changeOrigin: true },
      },
    },
  }
})
