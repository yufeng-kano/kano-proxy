# Extension seams

The `kano-proxy-core` crate (`apps/api/crates/kano-proxy-core`) is a library: a router factory, configuration types and a small set of composition-time seams. It never looks up another user's rows, adds routes or reads terms on its own; whatever does that is passed in when the app is built. The web app's core (`createWebApp` in `apps/web/src/bootstrap.ts`, options in `apps/web/src/extensions.ts`) works the same way.

In this repository two places compose them. The server binary `kano-proxy-api` (`apps/api/crates/kano-proxy-api/src/main.rs`, with the library `kano_proxy_api` beside it) builds the core with the team pool extension ([teams.md](./teams.md)), the team and App connect routes ([app-connect.md](./app-connect.md)) and their retention sweep, and, when `PUBLIC_SITE=true`, the terms date of the public site ([public-pages.md](./public-pages.md)). The web app's `main.ts` (`apps/web/src/main.ts`) passes the Team page and its Providers-row switch, the App connect authorize page and, when the public site is switched on, the home page and the legal pages.

## Module boundaries

- The core crate exports a router factory (`build_router`), configuration types and explicit extension traits. The server binary is what runs it; the library default is no pool extension, no extra routes and no terms.
- The web app exposes `createWebApp` and explicit route, navigation, account-menu, settings-section and Providers-row extension options (§ Web shell). Modules that a composing `main.ts` reuses are imported by path through the `@` alias, such as the account reset (`accountReset`, `turnoverAtOrBefore`, `DAY_MS` from `apps/web/src/services/resets.ts`, with the `UsageWindow` type from `apps/web/src/types`): the reset of an account's account-wide window as upstream reports it, the same reset that window's pace mark follows ([admin-ui.md](./admin-ui.md) § Settings dialog). Teams uses it so a limit's first reset turns over with the account instead of with a copy of that rule ([teams.md](./teams.md) § Web).
- Extensions are passed at composition time; there is no global mutable plugin registry. Constructing two apps must not leak routes, middleware or policies between them.
- Authentication establishes the caller. Credentials are never returned to clients.
- Personal pools are isolated by default. Cross-user account access exists only through the explicit pool extension below; unrestricted cross-tenant lookup is forbidden. Teams, sharing, member roles and limits are built on it in the server binary; the core carries only the share descriptor (`ShareInfo { team_id, team_name, owner_label }`) that the extension hands it.
- Code that must change its own rows and an API key together passes its transaction to the core's key functions (`create_key`, `create_key_for_device`, `delete_key` accept any Postgres executor, [auth.md](./auth.md) § Client API keys). The key commits or rolls back with those rows. App connect mints and replaces its key this way ([app-connect.md](./app-connect.md) § One key per user and app).
- Core migrations are immutable. The server binary's own migrations have distinct names and their own history table (`cloud_migrations`), and apply after the core's ([database.md](./database.md) § Migrations).

## Pool extension

A composing binary passes a `PoolExtension` (`apps/api/crates/kano-proxy-core/src/pool/extension.rs`) with `AppStateBuilder::pool_extension`. The server binary passes the team pool extension (`TeamPoolExtension`, [teams.md](./teams.md) § Core dependency: pool extension). With no pool extension, the library default, nothing is ever shared; with it, a user in no team has nothing shared with them. The extension is the only sanctioned cross-user path; the core never looks up another user's rows on its own.

```rust
pub struct ShareInfo { pub team_id: String, pub team_name: String, pub owner_label: String }
pub struct SharedAccount {
    pub account: AccountRow,          // another user's upstream_accounts row of a builtin provider
    pub priority: i32,                // the viewer's own ordering; merged with the viewer's rows by (priority DESC, created_at DESC)
    pub share: ShareInfo,
    pub usage: Option<AccountUsage>,  // only when asked with `usage: true` (the Providers page); routing never asks
}
pub struct SharedCustomProvider {
    pub provider: CustomProviderRow,  // another user's custom_providers row
    pub account: AccountRow,          // that endpoint's one upstream_accounts row (the owner's user_id)
    pub share: ShareInfo,
    pub usage: Option<AccountUsage>,  // as above
}
pub struct SharedCliProvider {
    pub provider: CliProviderRow,     // another user's cli_providers row
    pub account: AccountRow,          // its one internal upstream_accounts row (the owner's user_id)
    pub share: ShareInfo,
    pub usage: Option<AccountUsage>,  // as above
}
pub enum LeaseOutcome { Consumed, Released }
pub trait AttemptLease { async fn settle(&self, outcome: LeaseOutcome) -> anyhow::Result<()>; }
pub enum ReserveOutcome {
    Ungoverned,                       // not governed by the extension
    Skip,                             // exhausted or uncovered: move on without using an attempt
    Admitted(Box<dyn AttemptLease>),
}

pub trait PoolExtension {
    async fn list_shared(&self, cx: &AppState, viewer_user_id: &str, provider: ProviderId, options: ListSharedOptions) -> anyhow::Result<Vec<SharedAccount>>;
    /// Custom endpoints shared with the viewer, every slug at most once. Default: none.
    async fn list_shared_custom(&self, cx: &AppState, viewer_user_id: &str, options: ListSharedOptions) -> anyhow::Result<Vec<SharedCustomProvider>>;
    /// CLI providers shared with the viewer, every slug at most once across both lists. Default: none.
    async fn list_shared_cli(&self, cx: &AppState, viewer_user_id: &str, options: ListSharedOptions) -> anyhow::Result<Vec<SharedCliProvider>>;
    /// Every candidate attempt, own or shared.
    async fn reserve_attempt(&self, cx: &AppState, ctx: ReserveContext<'_>, candidate: &RoutingCandidate) -> anyhow::Result<ReserveOutcome>;
    /// Reorder a shared row inside the viewer's pool; `false` when the viewer may not (the order route answers 409, the pool changed).
    async fn set_shared_priority(&self, cx: &AppState, viewer_user_id: &str, account_id: &str, priority: i32) -> anyhow::Result<bool>;
    /// Extra bars for the viewer's own rows of one provider (Providers page only). Default: none.
    async fn own_bars(&self, cx: &AppState, viewer_user_id: &str, provider: ProviderId, account_ids: &[String]) -> anyhow::Result<HashMap<String, Vec<UsageWindow>>>;
    /// Names for borrowed accounts the viewer may still see (`GET /api/logs`). Default: none.
    async fn label_shared(&self, cx: &AppState, viewer_user_id: &str, account_ids: &[String]) -> anyhow::Result<HashMap<String, SharedLabel>>;
}
```

`ReserveContext` carries `user_id` and `upstream_model`; `ListSharedOptions` carries `usage`; `AccountUsage` is `{ windows, show_credits }`; `SharedLabel` is `{ label, owner_label }`. In this section "owner" is the user whose row is lent, which Teams calls the sharer.

Core obligations:

- `routing/candidates.rs` merges `list_shared` rows into unpinned builtin-pool candidates, and `GET /api/providers/:provider/accounts` lists them, in the same `(priority DESC, created_at DESC)` order (with the `share` descriptor; the core never includes the owner's upstream usage, but the route asks `list_shared` with `usage: true` so the extension may attach its own `usage.windows` for the viewer — Teams attaches the viewer's limit bars and the share's `Cap` bars, followed by the account's stored windows when an `unlimited` row of the viewer covers it; with those, `usage.show_credits` asks the route to add a Codex account's stored `credits` facts as `usage.credits` and to report `on_credits` for the row, both read off the row's own stored facts so the extension never copies them — routing never asks) and to the catalog's bound-provider set. A pinned builtin group target whose id is not one of the viewer's own rows resolves through the same `list_shared` list (validated at write time, re-resolved per request), so a viewer may order a teammate's account against their own; a row that stops being shared leaves the pin unresolved ([providers.md](./providers.md) § Model groups "Account pinning").
- **Shared custom endpoints.** A model prefix resolves builtin → the caller's own custom slug → the caller's own CLI slug → a slug in `list_shared_custom` ([providers.md](./providers.md) § Custom endpoints "Shared endpoints"). The caller's own provider always wins, so a shared endpoint whose slug the viewer already uses is unreachable for them and is reported as `shadowed` wherever it is listed. A shared endpoint contributes exactly one candidate: the owner's `custom_providers` row builds the adapter, the owner's account row carries the key and the request-edit switches, and the candidate carries the `share` descriptor like a borrowed builtin row, so `reserve_attempt`, lease settlement, owner-scoped bench writes and the borrower-safe response headers apply unchanged. The same list feeds the catalog (one section per shared endpoint, fetched with the shared key, cached under the **owner's** user id and slug so owner and borrowers read one entry), `GET /api/custom-providers` (a separate `shared` array: name, slug, format, status, `share`, the extension's `usage`, `shadowed`, the owner's request-edit switches; never `base_url`, `count_tokens_url` or the key mask), the group-target validator (an unpinned target may name a shared slug; a pin never names a shared endpoint's key row, since the endpoint is one key and the unpinned target already means exactly it) and the Overview's live-provider set. Every write route looks a custom provider up by `(id, user_id)`, so a borrower's write on a shared endpoint is `404`. A `list_shared_custom` error is **propagated** where the shared endpoint may be the whole answer — request routing (direct and group targets, which ask at most once per request or per `GET /api/model-groups`, and only after a prefix missed the caller's own namespace) and the group-target validator (which asks only when a target's prefix missed the caller's own namespace, so a group of the caller's own providers never depends on the extension) — so the caller gets the same retryable `500` a storage error gives, never a misleading `400 invalid_model`; the display readers (`GET /api/custom-providers`, the catalog, the Overview) log it and read "nothing shared". A borrowed custom endpoint's response headers are reduced to `content-type` on every delivery path (an arbitrary gateway's headers can locate or identify it; the transport already decodes `content-encoding`), while a borrowed builtin row keeps the denylist below. A shared section's catalog error reaches a borrower as the fixed `models unavailable`, never the adapter's text (a connect error names the owner's base URL); the owner's own view of the same cache entry keeps the real text.
- **Shared CLI providers.** A CLI provider is lent the same way as an endpoint, through `list_shared_cli`: one slug, one candidate, the owner's row building the adapter. The adapter's transport is the tunnel registry's entry for the **owner's** `cli_providers.id`, so a borrower's request travels down the owner's socket to the owner's machine and comes back the same way; nothing about the tunnel changes, since the registry is keyed by provider id and never by caller. A prefix that missed the caller's own namespace is looked up in `list_shared_custom` first and in `list_shared_cli` only when that missed, and the extension hands out each slug at most once across both lists, so the order never decides between two. A borrower reaches only the models the owner exposes (the stored report with the owner's expose filter, as the catalog shows them): any other model under the slug resolves to nothing, whatever the owner's local server holds, while the owner's own requests stay unfiltered. Everything the endpoint bullet says about the candidate holds unchanged: the owner's internal account row carries the request-edit switches and takes the bench (`"offline"` when the owner's agent is down, cleared by the owner's next connect), `reserve_attempt` and lease settlement apply, a pin never names the shared row, and the response headers are reduced to `content-type`, since the owner's local server is as arbitrary as a gateway. The same list feeds the catalog (one section per shared provider from the owner's stored report with the owner's expose filter, no fetch, like the owner's own section), `GET /api/cli/providers` (a separate `shared` array: name, slug, format, `connected`, the exposed models with their report time, `share`, the extension's `usage`, `shadowed`, the owner's request-edit switches; never the device name or the custom request fields' JSON), the group-target validator, the Overview's live-provider set, and the web pages that list shared endpoints (Providers CLI section, Models, Groups picker, Logs picker). A `list_shared_cli` error propagates and is logged exactly where a `list_shared_custom` error is. The token-authenticated `GET /cli/v1/providers` stays the caller's own list: the CLI manages only what it registered. Every CLI write route looks a provider up by `(id, user_id)`, so a borrower's write is `404`.
- `dispatch_walk` calls `reserve_attempt` immediately before each attempt's acquire; a `Skip` is not counted toward `MAX_ATTEMPTS`. A lease is settled exactly once, at the point the core already decides that attempt's `request_logs` row: `released` when the attempt was benched/retried, when a non-stream upstream error status is passed through, or when the row carries an `error_code` and no upstream bytes reached the client; `consumed` otherwise. "Output" is byte-level on purpose: the core does not parse protocol events to decide a lease, so a composing binary that needs a protocol-aware rule applies it in a `RequestPolicy` (§ Seams without a caller). For streams that is the stream-close write, so a lease may outlive the returned `Response`.
- Unpause/delete/patch on a shared row from a non-owner return 403. The ordering write is the exception: `PUT …/accounts/order` delegates a shared row to `set_shared_priority`, which orders it inside the viewer's own pool only.
- Credentials of shared accounts are decrypted only inside dispatch, as for own accounts, and never returned by any route.
- A shared candidate's request edits ([providers.md](./providers.md) § Request edits) are the owner's switches on the row `list_shared` handed over, and only those: the borrower's own accounts and settings never touch a lent account. The row is the owner's `upstream_accounts` row, so the switches ride on it and the extension needs nothing new. `GET …/accounts` reports them on the shared row as `strip_fast_mode` / `strip_claude_code_line` / `force_cache_ttl_1h`, and a borrower's `PATCH` on that row answers 403 like the other owner-only writes.
- A borrowed row's upstream response headers are stripped of everything that states the **owner's** account rather than this request — rate-limit budgets and resets (`anthropic-ratelimit-*`, `x-ratelimit-*`, the internal `x-kano-ratelimit-reset`), `retry-after`, and any organization/account identifier — on every delivery path (non-stream passthrough, streamed passthrough, audio). Own rows pass headers unchanged, as does every row when no pool extension is composed.

The optional `label_shared` lets the Logs page name a borrowed account: `routes/logs.rs` collects the page's `account_id`s that are not the viewer's own rows and asks the extension once; an id it returns renders as the label with a Shared tag and `account_shared_by` set to its `owner_label`, an id it omits falls back to the label stored on the row at write time with the removed tag ([admin-ui.md](./admin-ui.md) § Logs page). The extension decides what "may still see" means; Teams answers only for accounts currently shared with the viewer's team whose sharer is still a member.

The optional `own_bars` lets the extension put bars before the upstream windows on the viewer's own rows on the Providers page (Teams puts the `Cap` bars of an account the viewer lends out there); those bars are added after the routing dot was decided and never reach `routing/facts`.

## Web shell

`createWebApp(extensions)` takes one `WebExtensions` object (`apps/web/src/extensions.ts`). Every field is optional; the core reads it through `useWebExtensions()` and never writes back. What the web app's `main.ts` passes today:

| Option | Passed by `main.ts` | Used for |
|---|---|---|
| `routes` | always | `/team` and `/connect/authorize`; with the public site on, also `/home`, `/terms`, `/privacy` |
| `navigation` | always | the **Team** sidebar entry |
| `providerRowAccessory` | always | the team sharing switch (`apps/web/src/teams/ProviderSharingLine.vue`) |
| `landing` | public site on | `/home` |
| `loginLinks` | public site on | Terms of Service and Privacy Notice in the sign-in footer |
| `noticeTerms` | public site on | the same two documents on the usage notice checkbox |
| `accountMenu` | public site on | the **Home page** entry |
| `settingsSections` | never | — |
| `shell` | never | — |

`shell` reshapes the shell's chrome ([admin-ui.md](./admin-ui.md) § Layout: the shell):

```ts
export interface ShellOptions {
  changelog?: boolean                 // false: no Changelog link, no version badge, no /changelog route, no /api/changelog request
  docs?: "sidebar" | "accountMenu"    // where the Documentation link lives; "sidebar" is the default
}
```

Both exist for an instance whose release notes are not written for the people signed in to it. Hiding the page does not unmount `/api/changelog`: a composing binary that hides it lists that path in `Extensions::shadowed_paths` and answers it itself, or leaves `GITHUB_REPO` unset so the core's route reports unavailable.

`settingsSections` adds sections to the Settings dialog after the core's General and Account ([admin-ui.md](./admin-ui.md) § Settings dialog):

```ts
export interface SettingsSection {
  name: string          // the `?settings=` value; a core name is ignored
  label: string
  icon: Component
  component: Component  // renders the section's groups; the dialog draws its heading
  clearQuery?: readonly string[] // one-shot query keys this section reads (a return from another site), dropped when the dialog closes
}
```

A page moved into Settings keeps its old path as a redirect to `/overview?settings=<name>`, carrying the rest of the query, so bookmarks and returns from another site still land on it. A section draws with `SettingsGroup` and `SettingsRow` from `apps/web/src/components/settings/`.

Routes passed in `routes` read two `meta` flags the same way core routes do:

- `bare: true` renders the page outside the shell, with no sidebar, header or nav, like the CLI authorize view ([admin-ui.md](./admin-ui.md) § CLI authorize view). The route stays session-gated unless it is also `public`.
- `restorable: false` keeps the path out of the persisted last route, so a reopened tab never lands on it ([admin-ui.md](./admin-ui.md) § View preferences). Use it for a page that only makes sense with its one-shot query, such as an authorize page.

Two more fields shape what a signed-out visitor meets. Without them, visitors go straight to sign-in.

- `landing` is the path of a `public` route passed in `routes`: the landing page. A signed-out visitor who opens the bare root lands there instead of on the sign-in page, and the sign-in page's logo links to it. Any other path is a deep link and still goes through sign-in, and a signed-in visitor on the root still lands in the app. Mark the route `restorable: false` as well, or a signed-in user who opened it would be returned there on the next visit ([admin-ui.md](./admin-ui.md) § View preferences).
- `loginLinks` adds `{ label, href }` links to the sign-in page's footer after Documentation, such as the operator's terms and privacy notice. They are plain anchors, so an `href` may leave the app.

`noticeTerms` takes the same `{ label, href }` shape: the documents a user agrees to on the usage notice page ([admin-ui.md](./admin-ui.md) § Usage notice page), such as the operator's Terms of Service and Privacy Notice. With them the checkbox reads "I have read this notice and agree to the …" with the links; without them, "I have read this notice." The links open in a new tab, so the page and its ticked box stay. Pass them together with a terms date on the server (§ Usage notice).

`providerRowAccessory` is a component the Providers page renders on each of the viewer's **own** rows: every builtin account row, every custom endpoint card with an `account_id`, and every CLI provider row with an `account_id` ([admin-ui.md](./admin-ui.md) § Providers page). It never renders on a shared row, a shared endpoint card or a shared CLI provider. It sits under the row's tags line, at rest, outside the section's edit gate, and it gets three props:

```ts
interface ProviderRowAccessoryProps {
  provider: string   // the builtin id, "custom" on a custom endpoint card, "cli" on a CLI provider row
  accountId: string  // the upstream_accounts row id (a custom endpoint's key row, a CLI provider's internal row)
  label: string      // the row's display name, for accessible names
}
```

The component decides on its own whether it has anything to say for that row and renders nothing otherwise, so a row it does not know grows no empty space. It reads and writes through its own state and routes; the core passes it nothing else and never reads anything back from it. Teams uses it for the sharing switch ([teams.md](./teams.md) § Web), which renders nothing for a user in no team.

## Usage notice

The core asks every signed-in user to accept its usage notice before any session route answers ([auth.md](./auth.md) § Usage notice). A composing binary whose own terms the user accepts on the same page passes their date, `YYYY-MM-DD`, with `AppStateBuilder::terms_date` (any other shape panics at `build`). The stored version becomes `<notice date>+<terms date>`, so a new date on either side asks everyone again; passing a date where there was none, or none where there was one, changes the version too. The server binary passes `TERMS_DATE` (`apps/api/crates/kano-proxy-api/src/main.rs`) only when `PUBLIC_SITE=true`, and changes it in the same change as the legal text ([public-pages.md](./public-pages.md) § Usage notice).

Routes that take `SessionUser` are gated like the core's; a page that must answer before acceptance takes `MaybeSessionUser`. A route that loads the session itself (`load_session_user`) is not gated by the extractor: it checks `state.notice().accepted_by(&user)` and answers `403 {"error":"notice_required"}` until the user accepts. The team and App connect routes do exactly that through one guard, `check` in `apps/api/crates/kano-proxy-api/src/http/guard.rs`: it loads the session (401 without one), checks the notice (403 `notice_required`), requires the app's Origin on every method but `GET` (403 otherwise), and marks every response `no-store`. App connect's token route is server-to-server and does not go through it ([app-connect.md](./app-connect.md) § Flow).

## Other seams

- **Routes.** `Extensions { routes, shadowed_paths }` goes to `build_router`. `routes` is merged after the core routes; the server binary passes the team routes merged with the App connect routes. `shadowed_paths` lists core paths the composing binary serves itself instead; only `/api/changelog` can be shadowed.
- **Extra sweep.** `spawn_scheduler(state, Some(sweep))` runs an `ExtraSweep` in the core's daily maintenance (03:17 UTC), after the core's own sweep and before the price table refresh. The server binary passes the team ledger, limit and connect-code sweep ([teams.md](./teams.md) § Data).
- **Tunnels.** `AppStateBuilder::tunnels` takes the CLI tunnel registry; the server binary passes `tunnel_registry_for(pool)` ([cli.md](./cli.md)).

## Seams without a caller

These stay in the library, with their tests, but nothing in this repository uses them today:

- `RequestPolicy` (`AppStateBuilder::request_policy`): a middleware that runs after API-key authentication on every model-request surface and may answer without calling the next layer or wrap the response. The server binary passes none.
- `Extensions::shadowed_paths`: the server binary passes an empty list, so the core's `/api/changelog` answers on every instance.
- `AppStateBuilder::service_name`: the `service` field of `GET /health`. The server binary keeps the default, `kano-proxy`.
- On the web, `settingsSections` and `shell`: the app's `main.ts` passes neither, so the Changelog link, the version badge and the sidebar Documentation link show on every instance.
