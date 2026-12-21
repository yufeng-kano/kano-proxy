import { readFileSync } from "node:fs"
import { describe, expect, it } from "vitest"
import { publicRoutes } from "../src/public/routes"
import { legalDocs, type Inline } from "../src/i18n/legal"

const paths = publicRoutes.map(route => route.path)
const operator = { brand: "Example Brand", legalName: "Example Operator" }

describe("public pages", () => {
  it("are reachable without a session, outside the shell, and never restored as the last page", () => {
    for (const route of publicRoutes) {
      expect(route.meta, route.path).toMatchObject({ public: true, bare: true, restorable: false })
    }
  })

  // Each page a client without JavaScript or a search engine reads gets its
  // static copy and no noindex, and the bare root gets the home page's
  // (docs/public-pages.md § Without JavaScript). A build with the public site
  // off has no such files, so the same paths fall back to the SPA index with
  // the headers every other SPA path gets.
  it("are the paths nginx serves from their static copies, without noindex", () => {
    const conf = readFileSync(new URL("../../../deploy/web/nginx.conf", import.meta.url), "utf8")
    const pages = /location ~ \^\/\(([^)]+)\)\$ \{([^}]*)\}/.exec(conf)
    const root = /location = \/ \{([^}]*)\}/.exec(conf)
    const spa = /location @spa \{([^}]*)\}/.exec(conf)
    expect(pages?.[1]?.split("|").map(name => `/${name}`).sort()).toEqual([...paths].sort())
    expect(pages?.[2]).toContain("try_files /$1.html @spa;")
    expect(root?.[1]).toContain("try_files /home.html @spa;")
    for (const block of [pages?.[2], root?.[1]]) {
      expect(block).not.toContain("noindex")
      expect(block).toContain('add_header Cache-Control "no-cache";')
    }
    expect(spa?.[1]).toContain("try_files /index.html =404;")
    expect(spa?.[1]).toContain('add_header X-Robots-Tag "noindex" always;')
    expect(spa?.[1]).toContain('add_header Cache-Control "no-cache";')
    expect(conf).not.toMatch(/refund/i)
  })

  it("link only to pages that exist", () => {
    const links = Object.values(legalDocs(operator, "ops@example.test"))
      .flatMap(doc => doc.sections)
      .flatMap(section => [...(section.paragraphs ?? []), ...(section.items ?? [])])
      .flat()
      .filter((part): part is Exclude<Inline, string> => typeof part !== "string")
    const internal = links.map(link => link.href).filter(href => href.startsWith("/") && !href.startsWith("/docs/"))
    expect(internal.length).toBeGreaterThan(0)
    for (const href of internal) expect(paths, href).toContain(href.split("#")[0])
  })
})
