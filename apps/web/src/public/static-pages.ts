/**
 * The public pages as plain HTML, for clients that do not run JavaScript
 * (docs/public-pages.md § Without JavaScript), such as crawlers and link
 * checkers that fetch a page once and never run the bundle.
 *
 * The build writes one file per page from the same copy the Vue pages render,
 * and nginx serves it for that path. A browser that runs the bundle hides the
 * copy before first paint, and mounting the app replaces it.
 *
 * Pure: vite.config.ts imports this at build time, so nothing here may reach
 * Vue, the router, the browser or import.meta.env. The build passes the
 * operator and the contact address it loaded.
 */
import { homeCopy, publicCopy } from "../i18n/copy"
import { legalDocs, legalTitles, type Inline, type LegalDoc, type Operator } from "../i18n/legal"

/** The core's copy the home page shows. The app reads it through `@/i18n`; the build passes it in. */
interface CoreCopy {
  pitchTitle: string
  pitchBody: string
  providers: { name: string; blurb: string }[]
}

interface StaticPage {
  /** The file next to index.html that nginx serves for `path`. */
  file: string
  path: string
  title: string
  description: string
  body: string
}

const LEGAL = ["terms", "privacy"] as const

const esc = (text: string) => text.replace(/[&<>"']/g, c => `&#${c.charCodeAt(0)};`)
const inline = (parts: readonly Inline[]) =>
  parts.map(part => (typeof part === "string" ? esc(part) : `<a href="${esc(part.href)}">${esc(part.text)}</a>`)).join("")

function frame(site: string, operator: Operator, contact: string, main: string): string {
  const year = String(new Date().getFullYear())
  const footer = [
    `<a href="/docs/">${esc(publicCopy.docs)}</a>`,
    ...LEGAL.map(id => `<a href="/${id}">${esc(legalTitles[id])}</a>`),
    ...(contact ? [`<a href="mailto:${esc(contact)}">${esc(contact)}</a>`] : []),
  ]
  return `<header><p><a href="/home"><strong>${esc(site)}</strong></a></p>`
    + `<nav aria-label="${esc(publicCopy.primaryNav)}"><a href="/docs/">${esc(publicCopy.docs)}</a> · <a href="/login">${esc(publicCopy.signIn)}</a></nav></header>`
    + `<main>${main}</main>`
    + `<footer><p>${esc(publicCopy.copyright(year, operator.brand))}</p><nav aria-label="${esc(publicCopy.footerNav)}">${footer.join(" · ")}</nav></footer>`
}

/** HomePage.vue's sections in order. */
function home(core: CoreCopy): string {
  const providers = core.providers.map(p => `<li><strong>${esc(p.name)}</strong>: ${esc(p.blurb)}</li>`).join("")
  const features = homeCopy.features
    .map(f => `<li><h3>${esc(f.title)}</h3><p>${esc(f.body)} <a href="${esc(f.href)}">${esc(f.link)}</a></p></li>`)
    .join("")
  const steps = homeCopy.steps.map(s => `<li><h3>${esc(s.title)}</h3><p>${esc(s.body)}</p></li>`).join("")
  return `<h1>${esc(core.pitchTitle)}</h1><p>${esc(core.pitchBody)}</p>`
    + `<p><a href="/login">${esc(homeCopy.getStarted)}</a> · <a href="/docs/">${esc(homeCopy.readDocs)}</a></p>`
    + `<section><h2>${esc(homeCopy.providersTitle)}</h2><ul>${providers}</ul><p>${esc(homeCopy.providersMore)}</p></section>`
    + `<section><h2>${esc(homeCopy.featuresTitle)}</h2><ul>${features}</ul></section>`
    + `<section><h2>${esc(homeCopy.stepsTitle)}</h2><ol>${steps}</ol><p><a href="/docs/guide/getting-started">${esc(homeCopy.stepsLink)}</a></p></section>`
}

/** LegalPage.vue's layout: paragraphs, then the list, per section. */
function legal(doc: LegalDoc): string {
  const sections = doc.sections.map(section => `<section><h2>${esc(section.heading)}</h2>`
    + (section.paragraphs ?? []).map(paragraph => `<p>${inline(paragraph)}</p>`).join("")
    + (section.items ? `<ul>${section.items.map(item => `<li>${inline(item)}</li>`).join("")}</ul>` : "")
    + `</section>`).join("")
  return `<article><h1>${esc(doc.title)}</h1><p>${esc(publicCopy.lastUpdated(doc.updated))}</p>${sections}</article>`
}

/** `site` is the brand as index.html's <title> carries it. */
export function staticPages(site: string, core: CoreCopy, operator: Operator, contact: string): StaticPage[] {
  const docs = legalDocs(operator, contact)
  return [
    { file: "home.html", path: "/home", title: site, description: core.pitchBody, body: frame(site, operator, contact, home(core)) },
    ...LEGAL.map(id => ({
      file: `${id}.html`,
      path: `/${id}`,
      title: `${legalTitles[id]} · ${site}`,
      description: `${legalTitles[id]} of ${site}, a service of ${operator.brand}, operated by ${operator.legalName}.`,
      body: frame(site, operator, contact, legal(docs[id])),
    })),
  ]
}

/**
 * The built index.html with the page's title and description, and its copy
 * inside #app. The inline script marks a browser that runs JavaScript before
 * the body is parsed, so the copy never paints there.
 */
export function renderInto(shell: string, page: StaticPage): string {
  for (const anchor of ["<title>", '<meta name="description" content="', "</head>", '<div id="app"></div>']) {
    if (!shell.includes(anchor)) throw new Error(`index.html no longer contains ${anchor}`)
  }
  const style = "height:100%;overflow-y:auto;box-sizing:border-box;max-width:760px;margin:0 auto;padding:24px;font:16px/1.6 system-ui,sans-serif"
  return shell
    .replace(/<title>[^<]*<\/title>/, () => `<title>${esc(page.title)}</title>`)
    .replace(/<meta name="description" content="[^"]*"/, () => `<meta name="description" content="${esc(page.description)}"`)
    .replace("</head>", () => `<script>document.documentElement.classList.add("js")</script><style>.js .static-page{display:none}</style></head>`)
    .replace('<div id="app"></div>', () => `<div id="app"><div class="static-page" style="${style}">${page.body}</div></div>`)
}
