# Public pages

What a signed-out visitor can see besides the core's sign-in page: a home page, the Terms of Service and the Privacy Notice. They are for an instance that serves the public, and they are off by default. With the switch off, none of them is in the web bundle, the sign-in page has no legal links, and the usage notice names no terms.

## Turning it on

One switch and three values, all in the root `.env`:

| Variable | Read by | Meaning |
|---|---|---|
| `PUBLIC_SITE` | the API at start (`ServerConfig::from_env`, `apps/api/crates/kano-proxy-api/src/config.rs`) and the web image build | `true` turns the public site on; `false` or empty (or unset) leaves it off |
| `OPERATOR_BRAND` | the web image build | the brand the pages show, in the footer and in the legal documents |
| `OPERATOR_LEGAL_NAME` | the web image build | the person or company legally responsible, named in the legal documents |
| `CONTACT_EMAIL` | the web image build | the contact address on the pages, in the footer and in the legal documents |

The path of each value:

- **API.** Both compose files load the root `.env` into the `api` container (`env_file`). `parse_public_site` trims the value and accepts exactly `true`, `false` or empty; anything else (`TRUE`, `yes`, `1`) stops the API at start with `PUBLIC_SITE must be true, false or empty`, which never echoes the value. With `true`, `main.rs` passes `TERMS_DATE` to `AppStateBuilder::terms_date` (§ Usage notice). That is the only thing the switch changes on the server: there are no server routes for these pages.
- **Web image.** `docker-compose.yaml` and `docker-compose.shared-host.yaml` pass all four as build arguments of the `web` image (`${NAME:-}`). `deploy/web/Dockerfile` declares them empty by default and exports each one as its `VITE_` name (`VITE_PUBLIC_SITE`, `VITE_OPERATOR_BRAND`, `VITE_OPERATOR_LEGAL_NAME`, `VITE_CONTACT_EMAIL`) only when it is non-empty, inside double quotes, in the same step as `pnpm build`. An empty argument therefore never overrides a value from `apps/web/.env.production`. One case stops that step before anything is built: `PUBLIC_SITE=true` with an empty `CONTACT_EMAIL` ends with `CONTACT_EMAIL is required with PUBLIC_SITE=true`, because the address committed in that file is the official instance's and would otherwise be named in this operator's legal pages.
- **Build.** `apps/web/vite.config.ts` reads the `VITE_` values from the `.env` files and the process environment (`loadEnv`). `VITE_PUBLIC_SITE` must be exactly `true`, `false` or empty (it is not trimmed); anything else stops the build with `VITE_PUBLIC_SITE must be "true", "false" or empty`. With `true`, the build stops unless `VITE_OPERATOR_BRAND`, `VITE_OPERATOR_LEGAL_NAME` and `VITE_CONTACT_EMAIL` are all non-empty after trimming, naming each one that is missing. The check runs for every Vite command, so `pnpm dev` with the switch on needs the three values too. `apps/web/.env.production` commits a `VITE_CONTACT_EMAIL`, which satisfies this check: a plain `pnpm build` with the switch on and no address of its own uses that one, which is why the image build refuses the case first (above). Set `CONTACT_EMAIL` to your own.
- **App.** `apps/web/src/config/operator.ts` is the only module that reads `VITE_PUBLIC_SITE` (on only when it is exactly `true`), `VITE_OPERATOR_BRAND` and `VITE_OPERATOR_LEGAL_NAME`; the contact address comes from `SITE.contactEmail` (`apps/web/src/config/site.ts`). The web app's `main.ts` then adds, only when the switch is on: the three routes (§ Routes), `landing: "/home"`, the Terms of Service and Privacy Notice as `loginLinks` (the sign-in footer) and as `noticeTerms` (the usage notice checkbox), and a **Home page** entry in the account menu ([extensions.md](./extensions.md) § Web shell). With the switch off the public routes are not imported, so the bundle holds no home page and no legal text.

The operator's brand and legal name are deployment configuration. They are never written into tracked files.

The API and the web image read the same `.env`, so they agree as long as both are rebuilt or recreated after a change: `docker compose up -d --build` rebuilds the web image with the new build arguments and recreates the `api` container with the new environment. Nothing checks that the two agree. A web build with the switch on next to an API with it off shows the legal links, and its notice checkbox names them, but the version the server stores carries no terms date: users who already accepted are not asked, and a change to the terms asks nobody. The reverse asks every user to accept terms the build does not link.

Before turning the switch on, read § Legal pages: the text is the official instance's.

## Routes

| Path | Page |
|---|---|
| `/home` | Home page: what Kano Proxy is, the providers it connects, its features and how to start |
| `/terms` | Terms of Service |
| `/privacy` | Privacy Notice |

All three are extension routes marked `public`, `bare` and `restorable: false` ([extensions.md](./extensions.md) § Web shell), declared in `apps/web/src/public/routes.ts`. `createWebApp` receives `landing: "/home"`, so a signed-out visitor who opens the bare root lands on the home page. A deep link such as `/team` still goes through sign-in, and a signed-in user who opens the root still lands in the app. Signed-in users reach the home page from the account menu (**Home page**). The core's sign-in page links its logo to the home page and carries Terms of Service and Privacy Notice in its footer ([admin-ui.md](./admin-ui.md) § Login page).

The three pages share one layout (`apps/web/src/public/PublicLayout.vue`). The header has the brand (a link to `/home`), Docs, and either **Sign in** or **Open app**. The footer has the copyright with the operator's brand, Docs, the two legal pages and the contact address. The pages scroll themselves, like the sign-in page, because the document does not scroll ([admin-ui.md](./admin-ui.md) § Login page). Styling uses the core's tokens only, in both themes.

`deploy/web/nginx.conf` serves `/home`, `/terms`, `/privacy` and the bare root without `X-Robots-Tag: noindex` when the build wrote their static copies (§ Without JavaScript), so search engines may index them. `/login`, `/docs/` and `/llms.txt` are indexable on every build. Every other path, and these four on a build with the switch off, is the SPA with `noindex`.

## Without JavaScript

A client that does not run JavaScript, such as a crawler or a link preview, would see only the SPA shell's title. The build therefore writes each public page as plain HTML too:

- `apps/web/src/public/static-pages.ts` renders the same copy the Vue pages show: the home page's sections and every section of each legal page, inside a minimal header and footer with the same links. It is pure, because `vite.config.ts` imports it at build time: it reaches no Vue, router, browser or `import.meta.env`, and the build passes it the operator and contact address it loaded. The core's copy the home page shows (the sign-in pitch and the providers) reaches it through relative imports of the core's English message catalog (`src/i18n/en.ts`) and `PROVIDERS`, not through `@`, which the config cannot resolve.
- A plugin in `vite.config.ts`, present only when the switch is on, takes the built `index.html`, sets the page's `<title>` and `description`, puts the copy inside `#app`, and writes `home.html`, `terms.html` and `privacy.html` beside it. Each file is the whole SPA shell, scripts included.
- A browser that runs the bundle never shows this copy. An inline script in `<head>` marks the document before the body is parsed, a rule hides the copy, and mounting the app replaces it.
- nginx serves these files by presence, so one configuration fits both builds: the bare root tries `/home.html`, and `/home`, `/terms` and `/privacy` try their own file. When the file is missing (the switch is off) the request falls back to the SPA's `index.html` with `noindex`, like any other app path, and the SPA's router decides what to show. HTML is always served `no-cache`.

## Home page

`apps/web/src/public/HomePage.vue`, copy in `apps/web/src/i18n/copy.ts` (`homeCopy`, `publicCopy`). The hero repeats the sign-in page's pitch, with **Get started** (or **Open app** for a signed-in user) and a link to the documentation. The provider list comes from the core's `PROVIDERS` and message catalog. Features describe only what the product does today, and each one links the documentation page that shows it. The last section lists the steps to start, with a link to the getting-started guide. The home page names the operator only through its footer.

## Legal pages

The copy lives in `apps/web/src/i18n/legal.ts`, English only like the app, and `apps/web/src/public/LegalPage.vue` renders it. These are the official instance's documents: every statement describes how the official instance runs, and only the operator's names and contact address come from configuration (`OPERATOR_BRAND`, `OPERATOR_LEGAL_NAME`, `CONTACT_EMAIL`). Another operator who turns the switch on replaces the text with their own first, for their service and jurisdiction.

Each statement follows the implementation:

- **Terms of Service** describe the service as built: who provides it, Google sign-in and acceptance by ticking the usage notice (§ Usage notice), what the service does, the user's API keys and their responsibility for requests made with them, the user's own upstream accounts used under each provider's terms, the risk that a provider restricts, suspends or bans an account used this way, responsibility for sharing an account with a team, acceptable use, the user's responsibility for their use (including covering the operator's loss from a claim their breach causes, to the extent the law allows), cost (the service takes no payments; providers bill the user's own accounts), changes, availability and liability, and ending use: a user who will not accept a change signs out and emails, and the operator revokes their keys and deletes the account ([auth.md](./auth.md) § Usage notice "Removing waits too").
- **Privacy Notice** lists who is responsible, what the service stores and for how long, as the code does it. That covers the Google profile and the 14-day session, which notice and terms version the user accepted and when, encrypted upstream credentials beside their plaintext identity and usage figures, hashed API keys, request metadata without prompt or completion content (kept 90 days), team data, CLI devices, the per-key record of claude.ai connector use (kept 90 days after the last call; the relayed connector traffic itself is not stored), the front proxy's access log, and the short-lived in-memory reasoning items. It names who receives data (the providers the user connects, Google for sign-in, an app the user approves on the connect page, and the user's team), the user's rights (deletion and export by email; there is no self-service account deletion or export), and the one cookie and the browser's local storage. A change to what the service stores, logs, shares or keeps updates this page in the same change.

Any wording change moves that page's "Last updated" date. The two dates move together with `TERMS_DATE` in `apps/api/crates/kano-proxy-api/src/main.rs`, the later of the two written `YYYY-MM-DD`, in the same change; a new `TERMS_DATE` asks every user to accept the usage notice again.

## Usage notice

Every user accepts the core's usage notice before the app opens ([auth.md](./auth.md) § Usage notice, [admin-ui.md](./admin-ui.md) § Usage notice page). An instance with the public site on adds its own terms to it:

- `createWebApp` receives `noticeTerms`: Terms of Service (`/terms`) and Privacy Notice (`/privacy`). The notice's checkbox then reads "I have read this notice and agree to the Terms of Service and Privacy Notice.", and each name opens its page in a new tab.
- The server binary passes `TERMS_DATE` to `AppStateBuilder::terms_date` only when `PUBLIC_SITE=true`. The version a user accepts is then `<core notice date>+<terms date>`, so a change to either asks every user again ([extensions.md](./extensions.md) § Usage notice). Turning the switch on or off changes the version as well, so it too asks everyone again.
- A user who has not accepted the current version sees the notice at their next visit to the web app. Their API keys keep working meanwhile; the notice gates the web session only.
- The team and app connect APIs load the session through one guard, `apps/api/crates/kano-proxy-api/src/http/guard.rs`, not the core's `SessionUser` extractor. The guard checks the notice too and answers `403 {"error":"notice_required"}` until the user accepts.
