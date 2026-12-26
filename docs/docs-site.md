# Public documentation site (`/docs/`)

The public documentation site of a kano-proxy instance, with `/llms.txt` as its machine-readable index. It tells an end user how to sign in, connect a subscription, issue a key, and point a coding agent at the proxy. Apart from it, the sign-in page and, on an instance with the public site on, the public pages ([public-pages.md](./public-pages.md)), everything on the host is behind Google sign-in and is deliberately kept out of search indexes (§ SEO).

## Why a separate static site

The admin UI is a client-rendered SPA behind a login wall; search engines and link-preview scrapers see an empty shell. A docs site needs real HTML, a sidebar, and full-text search. VitePress gives all three as static files with no runtime, no database, and no server rendering of the admin app. Nuxt was considered and rejected for now: it solves problems this site does not have (per-viewer content, one framework for the whole product) at the cost of a second runtime. Visual alignment with the admin UI is **not** a goal: the docs use the VitePress default theme as is (operator decision 2026-09-04).

## Location and build

| Path | Role |
|------|------|
| `apps/docs/` | VitePress project; installs and builds on its own |
| `apps/docs/.vitepress/site.ts` | `defineDocsConfig()`, which takes no arguments: `base: "/docs/"`, locales, sidebar, nav, local search, sitemap, the SEO head tags and the llms.txt hook |
| `apps/docs/.vitepress/config.ts` | The site: `defineDocsConfig()` plus `srcDir: "pages"` |
| `apps/docs/.vitepress/theme/` | Default theme plus the origin fill (below) |
| `apps/docs/pages/*.md`, `apps/docs/pages/zh-TW/*.md` | English (root) and Traditional Chinese content, one file per page in each tree |
| `apps/docs/.vitepress/dist/` | Build output (gitignored, like every `dist/`) |
| `apps/docs/.vitepress/cache/` | Dev cache (gitignored) |

The docs are served from the **same hostname** as the admin UI, under `/docs/`. The web image (`deploy/web/Dockerfile`) builds the web app, builds the docs, and copies the docs output into `apps/web/dist/docs/`; that single directory is what its nginx serves.

**No page dates.** VitePress can date each page from `git log` (`lastUpdated`), but the web image has no history to read: `.git` is dockerignored and the build stage has no git binary. So `lastUpdated` is off (`LAST_UPDATED` in `site.ts`).

**SPA fallback and the docs.** The static server answers an unknown path under `/docs/` with VitePress's own `404.html` and a real `404` status, and every other unknown path with the SPA's `index.html`. A blanket rewrite to `index.html` would swallow the documentation pages, so the two rules are separate and `/docs/` is matched first. Extensionless docs URLs (`/docs/guide/x`) resolve to `x.html`, which is what VitePress's own links expect.

What a deploy should show: `/docs/` and a docs page return 200 with their own titles, an app path such as `/overview` returns the SPA shell with `noindex`, and `/docs/no-such-page` returns 404. `/robots.txt` also carries `noindex` from the `location /` rule; harmless, since the file is read, not indexed.

Local: `pnpm dev` inside `apps/docs` serves the docs alone at `http://127.0.0.1:5174/docs/`.

CI (`ci-web.yml`) builds the docs beside the web app.

## The real hostname without hardcoding it

Tracked files and images keep placeholders ([deployment.md](./deployment.md)); the docs fill in the real hostname in two places.

**Code samples, in the browser.** A public docs page that only ever said `<your-domain>` would be useless to the reader, so a theme enhancement walks the rendered page's `code` elements after each route render and replaces `https://<your-domain>` with `location.origin` and any remaining `<your-domain>` with `location.host`. The static HTML still contains the placeholder; a person reading the page sees their instance's real URL, and the copy button copies what is shown. The fill is skipped under `vitepress dev`, where the docs server is not the proxy and filling would point every sample at port 5174.

Write every URL in the docs as `https://<your-domain>/...` exactly, so the fill matches. Do not invent other spellings of the placeholder.

**Absolute URLs, when the container starts.** Canonical and `hreflang` links, `og:url`, `sitemap.xml`, the llms.txt files and the `robots.txt` `Sitemap:` line need a real origin before any script runs. The build writes them with `https://origin.invalid` (or `APP_URL`, when set at build time). The web image's `deploy/web/public-origin.sh` runs from nginx's `/docker-entrypoint.d/` and replaces the placeholder in every served file with `https://$DOMAIN`, the same variable Caddy serves. Without `DOMAIN` the URLs become root-relative and the `Sitemap:` line is dropped; a `DOMAIN` that is not a hostname leaves the placeholder and logs why. The image stays the same for every instance.

## Content

English is the reference tree; `zh-TW/` mirrors it page for page with the same file names, so the language switcher (`i18nRouting`) lands on the same topic. A page added to one tree is added to the other in the same change.

The site is organised by what the reader is doing, and the sidebar follows the app's own sidebar where it describes the app (operator decision 2026-10-12).

| Sidebar group | Pages | Covers |
|---------------|-------|--------|
| (home) | `index.md` | What the proxy does, the three things a reader can do next |
| Get started | `guide/getting-started.md`, `guide/risks.md` | Sign in, connect one provider, set up one agent with the CLI, check the request in Logs; **Risks and terms**: what the usage notice says, at more length, and where each provider's terms are |
| The app | `app/overview.md`, `app/logs.md`, `app/providers.md`, `app/models.md`, `app/groups.md`, `app/access.md`, `app/team.md` | One page per page of the app, same names and order as the app's sidebar, where Team comes after the core's own entries (`APP_PAGES` in `site.ts`) |
| Coding agents | `agents/<tool>.md` | One page per coding agent: Claude Code, Codex CLI, Cursor, Cline, OpenCode, Gemini CLI |
| CLI | `cli/install.md`, `cli/agents.md`, `cli/local-models.md` | Install, sign a device in and update; `agent setup`, `restore`, `list` and `launch`; exposing a local model server ([cli.md](./cli.md)) |
| Reference | `reference/endpoints.md`, `reference/routing.md`, `reference/errors.md` | Base URLs, headers, `provider/model` ids, request parameters; how a request picks a provider and account; error responses and what to do about each |

A concept is explained once, on the page where the reader meets it: model groups on the Groups page, account pools and failover on the Providers page with the full rules in `reference/routing.md`. Other pages link there instead of repeating it.

Every page of **The app** has the same shape:

1. One sentence: what this page is for.
2. What is on it: each section, tab, table column or chart, and what it shows.
3. Common tasks as numbered steps.
4. Related pages.

Pages and controls are named exactly as the app labels them, in bold. The app ships English only ([i18n.md](./i18n.md)), so `zh-TW/` pages name them in English too, as the reader sees them, and the sidebar lists the app pages under their English names in both locales. A page written from memory drifts; each one is written against the page's source (`apps/web/src/pages/` and its components, `apps/web/src/i18n/`) and changes when that page changes. No screenshots: they go stale with every UI change and would need fixture data.

Every agent page has the same shape: one sentence on whether and how well the tool works through the proxy; setup with the CLI (`kano-proxy agent setup`) when the CLI supports the tool; setup by hand; how to check it works; limits; the source it was checked against. Explanations of why a setting is needed sit in a collapsed `::: details` block below the step that needs them, so the steps read straight through.

**Risks and terms** (`guide/risks.md`) repeats the usage notice's points with a sentence or two each, then lists each subscription provider's terms with links. It does not characterise any provider's terms beyond what the notice says: it points the reader to the source. Like an agent page, it ends with the date its links were checked. It changes when the notice changes.

Rules for the agent pages:

- **Verified, dated, sourced.** Third-party config keys change. Every agent page ends with the official source it was checked against and the check date. A setting that could not be verified against an official or otherwise reliable source is not written; the page says what is unknown instead.
- **Honest about limits.** If a tool cannot use the proxy for some feature, or at all, the page says so plainly at the top. Gemini CLI is the standing example: it speaks only Google's own API shapes, which this proxy does not expose.
- **Placeholders only for secrets and hosts.** `<your-api-key>` and `<your-domain>`; never a real key, never a real hostname.
- **Model ids are examples, marked as such.** The live list is the Models page and `GET /openai/v1/models`; the docs never claim a model exists.

Writing style, both languages:

- Answer first, then the steps. One idea per sentence, short sentences.
- No metaphors, no emoji, no em dashes, no filler such as "note that".
- Bullets for three or more parallel items; prose for fewer.
- Code, config keys, and env var names in backticks; commands and config files in fenced blocks.
- Traditional Chinese only in `zh-TW/`; write it as a native speaker would, not as a translation.

## SEO and indexing

Only `/docs/*`, `/login` and `/llms.txt` are meant to be indexed, plus, on an instance with the public site on, the bare root, `/home`, `/terms` and `/privacy` ([public-pages.md](./public-pages.md) § Routes). The admin routes render the same empty shell to a crawler and are hidden from indexes with a header, not with `robots.txt`: a `Disallow` stops crawling but not indexing of a linked URL, while `noindex` needs the crawler to fetch the page.

| Piece | Where | What it does |
|-------|-------|--------------|
| `deploy/web/nginx.conf` | web image | `X-Robots-Tag: noindex` on `location /` and `/assets/`, none on `/docs/`, `= /login` and `= /llms.txt`, nor on the bare root, `/home`, `/terms` and `/privacy` when the build wrote their static copies (otherwise they fall back to the SPA shell with `noindex`). A catch-all rather than a route list, because any unknown path also serves the SPA shell. Nothing to maintain when a route is added |
| `apps/web/public/robots.txt` | site root | Allows crawling, except the API prefixes (`/openai/`, `/anthropic/`, `/g/`, `/api/`, `/cli/v1/`): those are routed to the API server and never reach nginx, so the header cannot mark them, and an API surface is what `Disallow` is for. Its `Sitemap:` line points at `/docs/sitemap.xml` through the origin placeholder (§ The real hostname); without an origin the line is removed |
| `apps/web/index.html` | SPA shell | `description`, Open Graph and Twitter card tags, so a shared link to the app gets a preview card. Copy repeats the login pitch from the message catalog; keep them in sync |
| Router `afterEach` | SPA | Sets `document.title` to `<page> · <site name>` from the route's `titleKey` (a catalog key) or, on a route `main.ts` adds, its plain `meta.title`; a route with neither, such as the home page, shows the site name alone. Tabs and history stay readable. `<html lang>` is already set by `setLocale()` ([i18n.md](./i18n.md)) |
| `site.ts` | docs | Per page: `<title>`, `description`, `og:title`, `og:description`, `og:url`, `og:locale`, a `canonical` link to itself and `hreflang` links to its `en` and `zh-TW` twins plus `x-default` (English), so each language is indexed once and searchers see their own. `sitemap.xml` under `/docs/`, without `lastmod`, since pages carry no dates (§ Location and build). The 404 page gets none of the URL tags |

Not done, on purpose: `apple-touch-icon` and a web manifest (nobody installs an admin panel to a home screen), an `og:image` (no social card has been designed), and any structured data.

## llms.txt

The build writes the [llms.txt](https://llmstxt.org) set from the English sidebar, so every page is in it and the order is the site's (`apps/docs/.vitepress/llms.ts`, called from `buildEnd` in `site.ts`):

| File | Content |
|------|---------|
| `/docs/llms.txt`, also served at `/llms.txt` | The site name, its summary, a line saying samples use `https://<your-domain>`, then the home page under "Start here" and one link per page under the sidebar's group titles, each with the page's frontmatter `description` |
| `/docs/<page>.md` | The page's Markdown source without frontmatter, next to its HTML (`/docs/app/logs` → `/docs/app/logs.md`) |
| `/docs/llms-full.txt` | Every English page in sidebar order, for a reader that wants the whole site in one request |

English only: the zh-TW tree says the same things. The links are absolute through the origin placeholder. nginx serves `.md` as `text/markdown` and both text types as UTF-8.

## Links into the docs

- Login page footer: a "Documentation" link beside the contact address.
- Add account dialog: its warning banner links **Risks and terms** (`/docs/guide/risks`, new tab) ([admin-ui.md](./admin-ui.md) § Providers page). The usage notice's own text links nothing but the operator's Terms of Service and Privacy Notice, and only on an instance with the public site on ([public-pages.md](./public-pages.md) § Usage notice), in a new tab so the ticked box stays: the notice is the whole text the user agrees to, so it does not send them elsewhere to read more. The sign-in footer under it keeps its usual links (Documentation, the Terms of Service and Privacy Notice when the public site is on, the contact address).
- Share dialog (Team page): its warning links **Risks and terms** (`/docs/guide/risks`, new tab) ([teams.md](./teams.md) § Dialogs).
- Public pages (public site on only): the header and footer link `/docs/`; the home page links `/docs/` and `/docs/guide/getting-started`, and each feature links its page (`reference/endpoints`, `reference/routing`, `app/groups`, `app/logs`, `app/team`, `cli/local-models`; `homeCopy` in `apps/web/src/i18n/copy.ts`). The static copies (`apps/web/src/public/static-pages.ts`) carry the same links, so a moved page changes them too ([public-pages.md](./public-pages.md) § Home page).
- Signed-in sidebar: a "Documentation" entry above Changelog, opening in a new tab, on every instance. It and the sign-in footer link use the `nav.docs` catalog key. The web shell's `docs: "accountMenu"` option would move the sidebar entry into the account menu; `main.ts` passes no shell options, so it stays in the sidebar ([extensions.md](./extensions.md) § Web shell).
