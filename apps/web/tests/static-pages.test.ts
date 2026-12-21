import { describe, expect, it } from "vitest"
import { renderInto, staticPages } from "../src/public/static-pages"
import { publicRoutes } from "../src/public/routes"
import { legalDocs, legalTitles } from "../src/i18n/legal"

const esc = (text: string) => text.replace(/[&<>"']/g, c => `&#${c.charCodeAt(0)};`)
const core = { pitchTitle: "One <endpoint>", pitchBody: "Keys & accounts", providers: [{ name: "Codex", blurb: "Your ChatGPT subscription" }] }
const operator = { brand: "Example Brand", legalName: "Example Operator (Ex & Co)" }
const contact = "ops@example.test"
const pages = staticPages("Kano Proxy", core, operator, contact)
const page = (path: string) => pages.find(p => p.path === path)!

// docs/public-pages.md § Without JavaScript: what a client that never runs the
// bundle must still find on each public page.
describe("static copies of the public pages", () => {
  it("exist for exactly the public routes", () => {
    expect(pages.map(p => p.path).sort()).toEqual(publicRoutes.map(r => r.path).sort())
    expect(pages.map(p => p.file).sort()).toEqual(["home.html", "privacy.html", "terms.html"])
  })

  it("link the two legal pages and the contact address from every page", () => {
    for (const p of pages) {
      for (const href of ["/terms", "/privacy", `mailto:${contact}`]) expect(p.body, p.path).toContain(`href="${href}"`)
    }
  })

  it("name the operator they were given, escaped, and no other", () => {
    for (const p of pages) expect(p.body, p.path).toContain(`© ${new Date().getFullYear()} ${esc(operator.brand)}`)
    for (const id of ["terms", "privacy"] as const) {
      const p = page(`/${id}`)
      expect(p.body).toContain(esc(operator.legalName))
      expect(p.description).toBe(`${legalTitles[id]} of Kano Proxy, a service of ${operator.brand}, operated by ${operator.legalName}.`)
    }
    const other = staticPages("Kano Proxy", core, { brand: "Other Brand", legalName: "Other Operator" }, contact)
    for (const p of other) {
      expect(p.body).not.toContain("Example")
      expect(p.description).not.toContain("Example")
    }
  })

  // Nothing is sold: no prices, plans, checkout, refunds or payment processor
  // on any page. The Terms say so in one sentence, which is the only mention of
  // paid plans anywhere.
  it("carry no pricing, refund or payment wording", () => {
    const forbidden = /pricing|refund|checkout|merchant|subscribe|billing period|allowance|upgrade|\$\d|usd \d|per month/i
    for (const p of pages) {
      const text = p.body.replace("there are no paid plans and we take no payments", "")
      expect(text, p.path).not.toMatch(forbidden)
      expect(text, p.path).not.toMatch(/paid plan/i)
      expect(p.description, p.path).not.toMatch(forbidden)
    }
    expect(page("/terms").body).toContain("there are no paid plans and we take no payments")
  })

  it("carry every section of each legal page", () => {
    const docs = legalDocs(operator, contact)
    for (const id of ["terms", "privacy"] as const) {
      const body = page(`/${id}`).body
      for (const section of docs[id].sections) expect(body).toContain(`<h2>${esc(section.heading)}</h2>`)
    }
  })

  it("go inside #app with the shell's own tags kept, escaped, and hidden from a browser that runs the bundle", () => {
    const shell = '<html><head><title>Kano Proxy</title><meta name="description" content="old" /><script type="module" src="/assets/index.js"></script></head><body><div id="app"></div></body></html>'
    const html = renderInto(shell, page("/terms"))
    expect(html).toContain("<title>Terms of Service · Kano Proxy</title>")
    expect(html).toContain('<script type="module" src="/assets/index.js"></script>')
    expect(html).toMatch(/classList\.add\("js"\)<\/script><style>\.js \.static-page\{display:none\}<\/style><\/head>/)
    expect(html).toContain('<div id="app"><div class="static-page"')
    const home = renderInto(shell, page("/home"))
    expect(home).toContain("One &#60;endpoint&#62;")
    expect(home).not.toContain("<endpoint>")
    expect(() => renderInto("<html></html>", page("/home"))).toThrow()
  })
})

// The documents are the operator's (docs/public-pages.md § Legal pages): their
// sections and dates change only on purpose, together with TERMS_DATE in the
// server binary.
describe("legal documents", () => {
  const docs = legalDocs(operator, contact)

  it("are the Terms of Service and the Privacy Notice, nothing else", () => {
    expect(Object.keys(docs).sort()).toEqual(["privacy", "terms"])
    expect(Object.keys(legalTitles).sort()).toEqual(["privacy", "terms"])
  })

  it("have exactly the expected sections", () => {
    expect(docs.terms.sections.map(s => s.heading)).toEqual([
      "Who provides Kano Proxy",
      "What the service does",
      "Your account and API keys",
      "The provider accounts you connect",
      "Acceptable use",
      "Your responsibility for your use",
      "Cost",
      "Changes",
      "Availability and liability",
      "Ending your use",
      "Contact",
    ])
    expect(docs.privacy.sections.map(s => s.heading)).toEqual([
      "Who is responsible",
      "What we store",
      "Why we use it",
      "Who receives it",
      "How long we keep it",
      "Your rights and choices",
      "Cookies and local storage",
      "Changes",
    ])
  })

  it("share one date, the usage notice's terms date", () => {
    expect(docs.terms.updated).toBe("21 December 2026")
    expect(docs.privacy.updated).toBe("21 December 2026")
  })

  it("name the operator and the contact address they were given", () => {
    const text = (id: "terms" | "privacy") => JSON.stringify(docs[id])
    for (const id of ["terms", "privacy"] as const) {
      expect(text(id)).toContain(operator.brand)
      expect(text(id)).toContain(operator.legalName)
      expect(text(id)).toContain(`mailto:${contact}`)
    }
  })
})
