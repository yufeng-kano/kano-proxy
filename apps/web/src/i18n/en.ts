/**
 * English message catalog — the reference locale.
 *
 * This is the *only* place user-facing copy lives. A string typed directly
 * into a template is a bug: it cannot be translated, and it escapes the review
 * this file gets.
 *
 * Voice rules for anything added here (see docs/i18n.md):
 *
 * - Speak to what the user gets, never to how the app works. No cache TTLs,
 *   poll intervals, "last updated", storage layers, or refresh mechanics —
 *   those are implementation facts, and the product surface is not their
 *   documentation.
 * - Errors say what failed and what to do, not which layer threw.
 * - Sentence case for everything except proper nouns; no trailing period on
 *   labels, buttons, or table headers; periods only in full sentences.
 * - `{placeholder}` interpolation; `…_one` / `…_other` sibling keys for
 *   anything counted, chosen by `Intl.PluralRules`.
 */

export const en = {
  // --- App chrome ---------------------------------------------------------
  "app.skipToContent": "Skip to content",
  "app.loading": "Loading",
  "app.closeMenu": "Close menu",
  "app.openMenu": "Open menu",
  "app.primaryNav": "Main",
  "app.signOut": "Sign out",
  "app.account": "Account",
  "app.updateAvailable": "Update available",

  // --- Settings dialog (docs/admin-ui.md § Settings dialog) ---------------
  "settings.title": "Settings",
  "settings.sections": "Settings sections",
  "settings.general": "General",
  "settings.account": "Account",
  "settings.appearance": "Appearance",
  "settings.theme": "Theme",
  "settings.themeHint": "System follows your device's light or dark setting.",
  "settings.theme.system": "System",
  "settings.theme.light": "Light",
  "settings.theme.dark": "Dark",
  "settings.pace": "Usage pace",
  "settings.pace.show": "Show pace on usage bars",
  "settings.pace.showHint": "On bars of a day or longer, a mark where even use would reach by the end of today.",
  "settings.pace.days": "Days you use it",
  "settings.pace.daysHint": "The week is shared out over these days. On a day off the mark stays put.",
  "settings.pace.days.all": "Every day",
  "settings.pace.days.weekdays": "Weekdays",
  "settings.pace.dayStart": "Day starts at",
  "settings.pace.dayStartHint": "Hours before this still count as the day before.",
  "settings.pace.note": "Kept in this browser only, like the theme.",
  "settings.thisBrowser": "This browser",
  "settings.resetViews": "Reset remembered views",
  "settings.resetViewsHint":
    "Column widths and hidden columns, page filters, the Overview range and scroll positions. Your data is not touched.",
  "settings.reset": "Reset",
  "settings.browserNote": "Theme and remembered views are kept in this browser only.",
  "settings.signedInWithGoogle": "Signed in with Google",
  "settings.notice": "Usage notice",
  "settings.noticeAgreed": "You agreed to the notice of {date}",
  "settings.noticeHint": "What Kano Proxy is, and the risks of using accounts through it.",
  "settings.risks": "Risks and terms",
  "settings.signOutHint": "Ends this browser's session. API keys and CLI devices keep working.",

  // --- Navigation ---------------------------------------------------------
  "nav.overview": "Overview",
  "nav.logs": "Logs",
  "nav.providers": "Providers",
  "nav.models": "Models",
  "nav.groups": "Groups",
  "nav.access": "Access",
  "nav.changelog": "Changelog",
  "nav.docs": "Documentation",

  // --- Shared actions -----------------------------------------------------
  "action.refresh": "Refresh",
  "action.retry": "Try again",
  "action.cancel": "Cancel",
  "action.close": "Close",
  "action.back": "Back",
  "action.copy": "Copy",
  "action.copied": "Copied",
  "action.dismiss": "Dismiss",
  // The row actions that keep a visible word: the one that destroys something
  // (Remove) and the one no glyph names on sight (Test). Every other row action
  // is a glyph whose words live in its accessible name — those names carry the
  // row's subject too (`providers.account.*`, `custom.*Endpoint`), since the
  // same action repeats down a list, and where a visible word exists the name
  // must contain it verbatim (WCAG 2.5.3).
  "action.remove": "Remove",
  "action.test": "Test",
  // Names the trailing edit column of a table, rendered visually hidden: a
  // blank `<th>` is an unnamed column to a screen reader.
  "action.edit": "Edit",
  "action.search": "Search",
  "action.done": "Done",
  "action.save": "Save",

  // --- Shared states ------------------------------------------------------
  "state.copyFailed": "Couldn't copy to the clipboard",
  "state.never": "Never",

  // --- Status -------------------------------------------------------------
  "status.active": "Active",
  "status.activeNoFable": "Active · no Fable",
  "status.activeFable": "Active · Fable",
  "status.standby": "Standby",
  "status.limited": "Limit reached",
  "status.benched": "Paused",
  "status.reauth": "Sign-in expired",
  // A status value this build does not know yet.
  "status.unknown": "Needs attention",

  // --- Overview (dashboard) ----------------------------------------------
  "overview.title": "Overview",
  "overview.range.label": "Time range",
  "overview.range.short.day": "Day",
  "overview.range.short.week": "Week",
  "overview.range.short.month": "Month",
  "overview.range.title.day": "Day (hourly view — click to pick date)",
  "overview.range.title.week": "Week (daily view — click to pick week)",
  "overview.range.title.month": "Month (daily view — click to pick month)",
  "overview.calendar.today": "Today",
  "overview.calendar.thisWeek": "This week",
  "overview.calendar.thisMonth": "This month",
  "overview.calendar.prevMonth": "Previous month",
  "overview.calendar.nextMonth": "Next month",
  "overview.calendar.prevYear": "Previous year",
  "overview.calendar.nextYear": "Next year",
  // Accessible names for the calendar cells: the visible label is a bare
  // number or a three-letter month, which says nothing on its own.
  "overview.calendar.weekOf": "Week of {start} to {end}",
  "overview.empty.title": "No requests yet",
  "overview.empty.body":
    "Once your clients start calling, usage and cache savings show up here.",
  "overview.empty.action": "Get your API key",
  "overview.metric.spend": "Spend",
  "overview.metric.requests": "Requests",
  "overview.metric.tokens": "Tokens",
  "overview.stat.errors": "Errors",
  "overview.stat.latency": "Avg latency",
  "overview.card.expand": "Expand {metric}",
  "overview.card.topModels": "Top models by {metric}",
  "overview.card.others": "Others",
  "overview.card.noActivity": "No activity in this range",
  "overview.spend.estimated": "Estimated from list prices",
  "overview.spend.coverage": "Estimated · covers {known} of {total} requests",
  "overview.spend.none": "No priced requests in this range",
  "overview.activity.label": "Activity",
  "overview.tab.tokens": "Tokens",
  "overview.tab.requests": "Requests",
  "overview.tab.cache": "Caching",
  "overview.tab.models": "By model",
  "overview.cache.cached": "Cached",
  "overview.cache.uncached": "Uncached",
  "overview.chart.emptyBucket": "No activity",
  "overview.chart.total": "Total",
  "overview.chart.bucketAria": "{when}: {detail}",
  "overview.chart.bucketNoData": "no activity",
  "overview.detail.model": "Model",
  "overview.detail.min": "Min",
  "overview.detail.max": "Max",
  "overview.detail.avg": "Avg",
  "overview.detail.sum": "Sum",
  "overview.detail.caption": "{metric} per model over the range",
  "overview.models.model": "Model",
  "overview.models.requests": "Requests",
  "overview.models.errors": "Errors",
  "overview.models.input": "Input",
  "overview.models.cached": "Cached",
  "overview.models.cacheWrite": "Cache write",
  "overview.models.output": "Output",
  "overview.models.cacheRate": "Cache rate",
  "overview.models.spend": "Spend",
  "overview.models.coverage": "on {known} of {total}",
  "overview.models.empty": "No model activity in this range",
  "overview.error.load": "Couldn't load your usage",

  // --- Logs ---------------------------------------------------------------
  "logs.title": "Logs",
  // Filters. "Errors" is the whole second option, so the group's name has to
  // say what is being narrowed rather than repeating one of its options.
  "logs.filter.provider": "Provider",
  "logs.filter.allProviders": "All providers",
  "logs.filter.show": "Show",
  "logs.filter.showAll": "All",
  "logs.filter.showErrors": "Errors",
  "logs.column.time": "Time",
  "logs.column.model": "Model",
  "logs.column.account": "Account",
  "logs.column.apiKey": "API key",
  "logs.column.type": "Type",
  "logs.column.status": "Status",
  "logs.column.input": "Input",
  "logs.column.cacheRead": "Cache read",
  "logs.column.cacheWrite": "Cache write",
  "logs.column.output": "Output",
  "logs.column.cost": "Cost",
  "logs.column.latency": "Latency",
  // "via" names the alias the client actually sent, so a group's traffic reads
  // apart from a direct call to the same model; "Account removed" and
  // "Key removed" are records deleted since the request ran — which happened
  // all the same, so the row stays and says which part of it is gone. When
  // the row still carries the record's last name, the shorter "Removed" sits
  // beside that name instead. "Shared" marks a row served by an account
  // another user lends the viewer.
  "logs.via": "via {group}",
  "logs.accountRemoved": "Account removed",
  "logs.keyRemoved": "Key removed",
  "logs.removed": "Removed",
  "logs.shared": "Shared",
  "logs.sharedBy": "Shared by {owner}",
  "logs.type.oauth": "OAuth",
  "logs.type.api": "API",
  // The row's own control: the visible text is the timestamp, so the name it
  // is given has to contain it verbatim (WCAG 2.5.3).
  "logs.openDetail": "Details for {time}",
  "logs.loadMore": "Load more",
  "logs.detail.title": "Request detail",
  "logs.detail.id": "Request id",
  "logs.detail.provider": "Provider",
  "logs.detail.alias": "Alias",
  "logs.detail.account": "Account",
  "logs.detail.apiKey": "API key",
  "logs.detail.keyRemoved": "Key removed",
  "logs.detail.upstreamStatus": "Upstream status",
  "logs.detail.error": "Error",
  "logs.empty.title": "No requests yet",
  "logs.empty.body": "Once your clients start calling, every request shows up here.",
  "logs.noResults.title": "No matching requests",
  "logs.noResults.body": "Nothing matches the filters you picked.",
  "logs.error.load": "Couldn't load your requests",
  "logs.error.loadMore": "Couldn't load more requests",
  // Day headings between the rows; past yesterday the heading is the date.
  "logs.day.today": "Today · {date}",
  "logs.day.yesterday": "Yesterday · {date}",
  // The model picker. "Used today" heads a list counted over the local day.
  "logs.picker.model": "Model",
  "logs.picker.allModels": "All models",
  "logs.picker.allAliases": "All aliases",
  "logs.picker.byModel": "By model",
  "logs.picker.byAlias": "By alias",
  "logs.picker.view": "List by",
  "logs.picker.usedToday": "Used today",
  "logs.picker.noAlias": "No alias",
  "logs.picker.meta": "{requests} req · {cost}",
  "logs.picker.empty": "Nothing used today",
  "logs.picker.kind.subscription": "Subscription (OAuth)",
  "logs.picker.kind.endpoint": "API endpoint",
  "logs.picker.kind.cli": "CLI tunnel",
  "logs.picker.kind.shared": "Shared API endpoint",
  // Rows: the alias names what the client sent, the arrow what it ran.
  "logs.noAliasRow": "no alias",
  // Columns control.
  "logs.columns.button": "Columns",
  "logs.columns.reset": "Reset",
  "logs.columns.note": "Saved in this browser",
  "logs.columns.resize": "Resize {column}",
  // The title menu and the export dialog.
  "logs.export.open": "Export…",
  "logs.export.title": "Export logs",
  "logs.export.intro": "Request metadata only. Prompts and replies are never stored, so they are not in the file.",
  "logs.export.range": "Time range",
  "logs.export.range.today": "Today",
  "logs.export.range.7d": "7 days",
  "logs.export.range.30d": "30 days",
  "logs.export.range.custom": "Custom",
  "logs.export.from": "From",
  "logs.export.to": "To",
  "logs.export.filters": "Filters",
  "logs.export.useFilters": "Use the page's filters",
  "logs.export.allStatuses": "All statuses",
  "logs.export.errorsOnly": "Errors only",
  "logs.export.columns": "Columns",
  "logs.export.columns.visible": "Columns shown in the table",
  "logs.export.columns.visibleNote": "{count} columns, in the table's order",
  "logs.export.columns.all": "All fields",
  "logs.export.columns.allNote": "Adds ids, type, upstream status and error code",
  "logs.export.format": "Format",
  "logs.export.format.csvNote": "Opens in Excel, Numbers or Google Sheets. Times in your local time zone.",
  "logs.export.format.jsonNote": "One array of objects, raw numbers, UTC times.",
  "logs.export.submit": "Export",
  "logs.export.invalidRange": "Pick a start date on or before the end date.",
  "logs.export.failed": "The export failed. Try again.",

  // --- Providers ----------------------------------------------------------
  "providers.title": "Providers",
  "providers.all": "All",
  "providers.group.custom": "Custom",
  "providers.addAccount": "Add account",
  // One gate per section, so its name is the section's — not a row's.
  "providers.section.edit": "Edit {section}",
  "providers.section.doneEditing": "Done editing {section}",
  // Accessible names for the row's actions. Every one is a glyph, so these are
  // the only words they have — name and tooltip both.
  "providers.account.resume": "Resume {name}",
  "providers.account.moveUp": "Move {name} up",
  "providers.account.moveDown": "Move {name} down",
  // The badge on the account requests route through first — the top of the
  // order the move arrows edit.
  "providers.account.primary": "Primary",
  "providers.account.rename": "Rename {name}",
  "providers.account.remove": "Remove {name}",
  "providers.account.removeTitle": "Remove this account?",
  "providers.account.removeConfirm": "Requests stop routing through it immediately.",
  "providers.account.noUsage": "Usage will appear once this account is used",
  // The fix for "Sign-in expired", beside the dot. It keeps its word — no
  // glyph names it — and the accessible name carries the account.
  "providers.account.reconnect": "Sign in again",
  "providers.account.reconnectLabel": "Sign in again as {name}",
  // The account still works, but its sign-in is about to end: on its stated
  // date, or because it could not be renewed. `when` is relative ("in 3
  // days", "in 20 minutes"); the exact time rides in the tooltip.
  "providers.account.signInEnds": "Sign-in ends {when}",
  // A usage read that failed for a reason other than sign-in. The visible note
  // is short; the upstream text rides in its tooltip and accessible name.
  "providers.account.usageStale": "Couldn't read usage",
  "providers.account.usageStaleDetail": "Couldn't read usage: {error}",
  // Antigravity and Codex report a credit balance beside their quota windows;
  // it has no total, so it is a labelled row with no bar — docs/admin-ui.md.
  // The row's label names the unit, so its amount does not repeat it.
  "providers.account.credits": "Credits",
  "providers.account.creditsLeft": "{credits} left",
  "providers.account.creditsUnlimited": "Unlimited",
  // Upstream says credits exist without a balance; the Codex CLI prints the same.
  "providers.account.creditsAvailable": "Available",
  // Codex's opt-in to keep routing on paid credits after the plan's limits.
  "providers.account.allowCredits": "Use credits after limits",
  "providers.account.allowCreditsHint": "Credits are spent only after the plan's limits run out.",
  // Beside the status: this row is routable only because it spends credits.
  "providers.account.onCredits": "On credits",
  "providers.account.plan": "{plan} plan",
  // A row another user shares with this one: it names who lends it, because
  // that is the only thing on the row the viewer does not own.
  "providers.account.shared": "Shared by {owner}",
  "providers.rename.title": "Rename account",
  "providers.rename.label": "Name",
  "providers.rename.placeholder": "Work account",
  "providers.rename.hint": "Leave blank to use {identity}",
  "providers.rename.tooLong": "Use 64 characters or fewer",
  "providers.rename.save": "Save",
  "providers.usage.resets": "Resets {when}",
  // The pace mark (docs/admin-ui.md § Providers page); {pct} is already formatted ("57%").
  "providers.usage.pace": "Today's pace {pct}",
  "providers.usage.paceTip": "Even use reaches {pct} by the end of today",
  "providers.empty.title": "No {provider} account yet",
  "providers.empty.body": "Connect one to start routing {provider} models.",
  "providers.error.load": "Couldn't load {provider} accounts",
  "providers.error.resume": "Couldn't resume the account",
  "providers.error.reorder": "Couldn't save the new order",
  "providers.error.remove": "Couldn't remove the account",
  "providers.error.rename": "Couldn't rename the account",
  "providers.error.strategy": "Couldn't change the routing strategy",
  "providers.error.allowCredits": "Couldn't change credit use",
  "providers.error.settings": "Couldn't change the setting",

  // --- Request edits ------------------------------------------------------
  // Per-account switches that change what Kano Proxy forwards upstream
  // (docs/providers.md § Request edits). The same two on every surface; the
  // line under each says what it does to requests sent to that account, and
  // the row's tags say which are on while the edit gate is closed.
  "providers.edits.accountTitle": "Request edits for this account",
  "providers.edits.fastMode": "Remove fast mode",
  "providers.edits.fastModeHint": "Requests sent to this account go at standard speed.",
  "providers.edits.fastModeHintClaude":
    "Requests sent to this account go at standard speed. Claude bills fast mode to usage credits.",
  "providers.edits.fastModeHintEndpoint": "Requests to this endpoint go at standard speed.",
  "providers.edits.line": "Hide Claude Code identity",
  "providers.edits.lineHintClaude":
    "Drops Claude Code's identity line from system prompts sent to this account, and Kano Proxy stops adding it. Claude may refuse or bill requests without it.",
  "providers.edits.lineHint": "Drops Claude Code's identity line and billing marker from requests sent to this account.",
  "providers.edits.lineHintAntigravity":
    "Drops Claude Code's identity line and billing marker, and rewrites the system-prompt sentences Google answers with a false 429.",
  "providers.edits.lineHintEndpoint": "Drops Claude Code's identity line and billing marker from requests sent to this endpoint.",
  "providers.edits.fastModeOn": "Fast mode removed",
  "providers.edits.lineOn": "Claude Code identity hidden",
  "providers.edits.cache": "Keep prompt cache for 1 hour",
  "providers.edits.cacheHint":
    "Every cache point in requests sent to this account lasts an hour instead of five minutes. Writing the cache costs more.",
  "providers.edits.cacheHintEndpoint":
    "Every cache point in requests to this endpoint lasts an hour instead of five minutes. Writing the cache costs more.",
  "providers.edits.cacheOn": "Cache kept 1 hour",
  "providers.edits.body": "Custom request fields (JSON)",
  "providers.edits.bodyDocs": "Format & variables docs",
  "providers.edits.bodyHint":
    "Merged into outgoing generation bodies (overwrites matching keys). Supports {{session_id}} anywhere in strings; leave empty to disable.",
  "providers.edits.bodyPlaceholder":
    '{\n  "prompt_cache_key": "{{session_id}}",\n  "prompt_cache_retention": "24h"\n}',
  "providers.edits.bodySave": "Save fields",
  "providers.edits.bodyClear": "Clear",
  "providers.edits.bodyInsertSession": "Insert {{session_id}}",
  "providers.edits.bodyInvalidJson": "Enter a valid JSON object.",
  "providers.edits.bodyNotObject": "Top-level value must be a JSON object ({ ... }).",
  "providers.edits.bodyTooLarge": "Custom request fields must be 16 KiB or smaller.",
  "providers.edits.bodyOn": "Custom request fields",

  // --- Routing strategy ---------------------------------------------------
  // How a pool or a group decides what a request runs on. One option ships
  // today and the control still says so out loud: knowing there is a routing
  // policy at all is the point, not choosing between two. The two description
  // lines answer the same question on the two surfaces — a pool orders the
  // accounts bound to it, a group orders the targets the user listed.
  "strategy.label": "Strategy",
  "strategy.ordered": "Ordered",
  "strategy.pool.ordered": "Priority order, first usable account",
  "strategy.group.ordered": "Targets tried in list order",

  // --- Provider descriptions (product copy, not mechanism) ----------------
  "provider.claude-code.name": "Claude Code",
  "provider.claude-code.blurb": "Your Anthropic subscription",
  "provider.codex.name": "Codex",
  "provider.codex.blurb": "Your ChatGPT subscription",
  "provider.grok.name": "Grok",
  "provider.grok.blurb": "Your xAI subscription",
  "provider.antigravity.name": "Antigravity",
  "provider.antigravity.blurb": "Your Google AI subscription",
  "provider.custom.name": "Custom endpoints",

  // --- Add account dialog -------------------------------------------------
  "addAccount.title": "Add {provider} account",
  "addAccount.intro": "Sign in with your {provider} account to add it to the pool.",
  "addAccount.start": "Continue",
  "addAccount.warning":
    "Using a subscription account outside the provider's own app may break its terms, and accounts used this way have been restricted or banned.",
  "addAccount.warningLink": "Risks and terms",
  "addAccount.manual": "Enter tokens manually",
  "addAccount.reconnect.title": "Sign in again as {name}",
  "addAccount.reconnect.intro":
    "Sign in to {name} with the same {provider} account. Its place in the order, name and group settings stay as they are.",
  "addAccount.openAuth": "Open sign-in page",
  "addAccount.claude.step1": "Approve access on the page that opened.",
  "addAccount.claude.step2": "Copy the code you're given and paste it below.",
  "addAccount.claude.label": "Authorization code",
  // Antigravity's sign-in ends on a localhost address nothing is serving, so
  // the browser shows an error page. That is expected, and the copy has to say
  // so before the user reads it as a failure and starts over.
  "addAccount.antigravity.step1": "Approve access on the page that opened.",
  "addAccount.antigravity.step2":
    "Google sends you to a localhost address that won't load. That's expected.",
  "addAccount.antigravity.step3": "Copy that address from the browser and paste it below.",
  "addAccount.antigravity.label": "Callback address",
  // Shared by every device-code provider (Codex, Grok) — the copy describes
  // the flow, not the brand, so it must stay provider-neutral.
  "addAccount.device.intro": "Enter this code on the page that opened.",
  "addAccount.device.waiting": "Waiting for you to approve…",
  "addAccount.device.check": "I've approved it",
  "addAccount.complete": "Finish",
  "addAccount.manual.title": "Enter tokens manually",
  "addAccount.manual.intro": "For accounts you already hold credentials for.",
  "addAccount.manual.accessToken": "Access token",
  "addAccount.manual.refreshToken": "Refresh token",
  "addAccount.manual.label": "Label",
  "addAccount.manual.optional": "Optional",
  "addAccount.manual.submit": "Add account",
  "addAccount.error.start": "Couldn't start sign-in",
  "addAccount.error.complete": "Couldn't finish sign-in",
  "addAccount.error.token": "Enter an access token",

  // --- Custom endpoints ---------------------------------------------------
  "custom.add": "Add endpoint",
  // Accessible names for the row's actions. Resume, Edit and Remove are glyphs,
  // so these are their only words; Test keeps visible text, which its name
  // repeats verbatim.
  "custom.resumeEndpoint": "Resume {name}",
  "custom.testEndpoint": "Test {name}",
  "custom.editEndpoint": "Edit {name}",
  "custom.removeEndpoint": "Remove {name}",
  // Reordering is display only — the copy must not suggest it changes routing
  // or which key a request uses.
  "custom.reorder.moveUp": "Move {name} up",
  "custom.reorder.moveDown": "Move {name} down",
  "custom.reorder.moving": "Moving",
  "custom.reorder.moved": "{name} is now {position} of {total}",
  "custom.error.reorder": "Couldn't save the new order",
  "custom.empty.title": "No custom endpoints",
  "custom.empty.body":
    "Point at any OpenAI- or Anthropic-compatible API and call it like every other model.",
  "custom.field.modelId": "Model prefix",
  "custom.field.endpoint": "Endpoint",
  "custom.field.key": "Key",
  "custom.field.countTokens": "Token count",
  "custom.field.countTokensOff": "Off",
  // An endpoint another user shares with the viewer (docs/admin-ui.md §
  // Providers page "Shared endpoints"). Its own prefix wins every request.
  "custom.shared.unavailable": "Unavailable",
  "custom.shared.shadowed": "You already have a provider with this prefix, so requests go to yours.",
  "custom.removeTitle": "Remove \"{name}\"?",
  "custom.removeConfirm": "Its stored key is deleted too, and requests to {slug}/… stop resolving.",
  "custom.test.ok": "Connected",
  "custom.test.okModels_one": "Connected · {count} model",
  "custom.test.okModels_other": "Connected · {count} models",
  "custom.test.failed": "Couldn't connect",
  "custom.test.sample": "For example: {models}",
  "custom.dialog.addTitle": "Add endpoint",
  "custom.dialog.editTitle": "Edit endpoint",
  // The dialog's two faces under one Save. Request is where this endpoint's
  // switches and custom request fields live (docs/admin-ui.md § Providers page).
  "custom.dialog.settings": "Endpoint settings",
  "custom.dialog.tabConnection": "Connection",
  "custom.dialog.tabRequest": "Request",
  "custom.dialog.tabRequestCount": "Request ({count})",
  "custom.dialog.format": "API format",
  "custom.dialog.formatOpenAI": "OpenAI",
  "custom.dialog.formatAnthropic": "Anthropic",
  "custom.dialog.formatLocked": "Can't be changed later",
  "custom.dialog.name": "Name",
  "custom.dialog.namePlaceholder": "My endpoint",
  "custom.dialog.slug": "Model prefix",
  "custom.dialog.slugPlaceholder": "my-endpoint",
  "custom.dialog.slugHint": "Call models as {example}",
  "custom.dialog.slugEditHint":
    "Call models as {example}. Changing it renames the prefix everywhere — you'll confirm first.",
  // The confirmation step a changed prefix opens before anything is sent
  // (docs/admin-ui.md § Providers page). It states what the server will
  // rewrite and what it cannot: the clients still calling the old prefix.
  "custom.rename.title": "Change model prefix?",
  "custom.rename.change": "{from} becomes {to}",
  "custom.rename.clients":
    "Requests using the old prefix fail as an invalid model from the next request on. Update every client that calls it.",
  "custom.rename.groupsLoading": "Checking your groups…",
  "custom.rename.groupsNone": "No group targets use this prefix.",
  "custom.rename.groups_one": "{count} group target is rewritten to the new prefix:",
  "custom.rename.groups_other": "{count} group targets are rewritten to the new prefix:",
  "custom.rename.groupsUnknown":
    "Couldn't load your groups. Any group target using this prefix is still rewritten.",
  "custom.rename.groupTargets_one": "{count} target",
  "custom.rename.groupTargets_other": "{count} targets",
  "custom.rename.back": "Back",
  "custom.rename.confirm": "Rename prefix",
  "custom.dialog.baseUrl": "Base URL",
  "custom.dialog.baseUrlHint": "Requests go to {url}",
  "custom.dialog.apiKey": "API key",
  "custom.dialog.apiKeyPlaceholderNew": "sk-…",
  "custom.dialog.apiKeyPlaceholderEdit": "Leave blank to keep the current key",
  "custom.dialog.models": "Models",
  "custom.dialog.modelsAuto": "Load automatically",
  "custom.dialog.modelsAutoHint": "Fetch the model list from this endpoint",
  "custom.dialog.modelsManual": "Enter manually",
  "custom.dialog.modelsManualHint": "List the model ids yourself",
  "custom.dialog.manualModels": "Model ids",
  "custom.dialog.manualModelsHint": "One per line",
  "custom.dialog.countTokensMode": "Token counting",
  "custom.dialog.countTokensEstimate": "Estimate",
  "custom.dialog.countTokensEstimateHint":
    "Count tokens locally with o200k_base (approximate; includes image dimensions and documents) so Claude Code's /context works out of the box",
  "custom.dialog.countTokensUrlMode": "URL",
  "custom.dialog.countTokensUrlModeHint":
    "Forward token-count requests to a gateway's Anthropic-compatible /v1/messages/count_tokens URL",
  "custom.dialog.countTokensOff": "Off",
  "custom.dialog.countTokensOffHint":
    "Always answer 0 without counting or calling the upstream",
  "custom.dialog.countTokensUrl": "Token-count URL",
  // A URL, not copy — `example.com` is the reserved documentation domain and
  // the path is the Anthropic wire path, so neither is translated.
  "custom.dialog.countTokensUrlPlaceholder":
    "https://your-gateway.example.com/v1/messages/count_tokens",
  // Says what it buys, and that this one is the whole address: every other URL
  // field here is a base the proxy appends a path to.
  "custom.dialog.countTokensUrlHint":
    "Used exactly as typed, with nothing added to the end.",
  "custom.dialog.testConnection": "Test connection",
  "custom.dialog.submitAdd": "Add endpoint",
  "custom.dialog.submitEdit": "Save changes",
  "custom.error.name": "Enter a name",
  "custom.error.slug": "Enter a model prefix",
  "custom.error.slugTaken": "That prefix is already used by another of your endpoints",
  "custom.error.slugFormat":
    "Use lowercase letters, numbers, and hyphens, starting and ending with a letter or number",
  "custom.error.baseUrl": "Enter a base URL",
  "custom.error.baseUrlInvalid": "Enter a valid URL",
  "custom.error.baseUrlHttps": "The URL must start with https://",
  "custom.error.countTokensUrl": "Enter a token-count URL",
  "custom.error.countTokensUrlInvalid": "Enter a valid token-count URL",
  "custom.error.countTokensUrlHttps": "The token-count URL must start with https://",
  "custom.error.apiKey": "Enter an API key",
  "custom.error.save": "Couldn't save the endpoint",
  "custom.error.resume": "Couldn't resume the endpoint",
  "custom.error.remove": "Couldn't remove the endpoint",
  "custom.error.load": "Couldn't load your endpoints",
  "custom.error.settings": "Couldn't change the endpoint's setting",
  "custom.error.requestDraft": "Fix the custom request fields before saving.",
  // The connection write landed; only the PATCH on its account row failed.
  "custom.error.saveRequestEdits":
    "Endpoint saved, but its request edits weren't. Try saving again.",

  // --- Models -------------------------------------------------------------
  "models.title": "Models",
  "models.searchPlaceholder": "Search models",
  "models.all": "All models",
  "models.count_one": "{count} model",
  "models.count_other": "{count} models",
  "models.column.id": "Model id",
  "models.column.name": "Name",
  "models.copyId": "Copy id",
  "models.empty.title": "No models yet",
  "models.empty.body": "Connect a provider and its models show up here.",
  "models.empty.action": "Connect a provider",
  "models.noResults.title": "No matches",
  "models.noResults.body": "Nothing matches \"{query}\".",
  "models.group.emptyGeneric": "Connect an account to load these models.",
  "models.group.emptyCustom":
    "Add model ids to this endpoint, or let it load them automatically.",
  "models.group.emptyShared": "Its owner manages this endpoint's model list.",
  "models.group.emptyCodex":
    "This provider doesn't publish a model list — use the model id from your ChatGPT plan.",
  // The catalog's fixed `group` section. Every other section is named by the
  // provider it came from; this one is the user's own names, so it gets a label.
  "models.error.load": "Couldn't load models",

  // --- Groups -------------------------------------------------------------
  "groups.title": "Groups",
  "groups.create": "Create group",
  "groups.count_one": "{count} group",
  "groups.count_other": "{count} groups",
  // The list row's warning dot, spelled out — on its title and for screen
  // readers, so the dot is never the only thing saying it.
  "groups.issues_one": "{count} target limited",
  "groups.issues_other": "{count} targets limited",
  "groups.updated": "Updated {when}",
  "groups.back": "All groups",
  "groups.column.model": "Model",
  "groups.column.route": "Route · failover order",
  // Accessible names for the row controls: several rows offer the same two
  // words, so the subject goes in the name. Each contains the visible label
  // verbatim (WCAG 2.5.3) — the copied value itself, and "Edit".
  "groups.copyModel": "Copy {model}",
  "groups.copyUrl": "Copy {url}",
  "groups.editGroup": "Edit {name}",
  "groups.empty.title": "No groups yet",
  "groups.empty.body":
    "A group is an endpoint of your own. Point a client at its base URL, and the model names you define there route to whatever you actually run — one name can try several accounts and providers in order.",
  "groups.delete": "Delete group",
  "groups.deleteTitle": "Delete this group?",
  "groups.deleteConfirm": "Its endpoint stops working immediately.",
  "groups.deleteAction": "Delete",
  "groups.dialog.editTitle": "Edit group",
  "groups.dialog.save": "Save changes",
  // The three column heads. Nouns, not verbs: they name what each side holds,
  // and they sit on one row, so they are read together.
  "groups.dialog.identityLabel": "Group",
  "groups.dialog.nameLabel": "Name",
  "groups.dialog.namePlaceholder": "Claude Code setup",
  "groups.dialog.nameHint": "A label for this group. Clients never send it.",
  // The endpoint identity: the slug is the URL, so the hint says what it makes
  // and the preview below shows it live.
  "groups.dialog.slugLabel": "Endpoint slug",
  "groups.dialog.slugPlaceholder": "my-tools",
  "groups.dialog.slugHint":
    "Lowercase letters, digits and hyphens. It becomes this group's base URLs:",
  "groups.dialog.slugMoves": "Changing the slug moves these URLs immediately.",
  "groups.dialog.mcpLabel": "MCP account",
  "groups.dialog.mcpNone": "None",
  "groups.dialog.mcpHint":
    "Claude Code started with kano-proxy agent launch on this group gets this account's claude.ai connectors. An account signed in before December 5, 2026 needs Sign in again on Providers first.",
  "groups.mcpAccount": "MCP: {account}",
  "groups.dialog.pickerLabel": "Pick targets",
  "groups.dialog.modelsLabel": "Group models",
  "groups.dialog.modelField": "New model name",
  "groups.dialog.modelPlaceholder": "gpt-4o",
  "groups.dialog.addModel": "Add model",
  "groups.dialog.addModelNamed": "Add model {name}",
  "groups.dialog.removeModel": "Remove model {name}",
  "groups.dialog.selectModel": "Edit targets of {name}",
  "groups.dialog.modelNameLabel": "Model name {name}",
  "groups.dialog.modelsHint":
    "Add a model name clients will send on this endpoint, then pick its targets from the catalog on the left.",
  "groups.dialog.targetsEmpty":
    "No targets yet — pick an account on the left, then choose the models it should serve.",
  // The account dimension. "Any account" is the unpinned state — the
  // provider's whole pool in its own order, rows shared with the viewer
  // included — and it reads the same on the list page and here. The hint sits
  // under it in the picker's account rail and counts the rows it stands for.
  "groups.account.any": "Any account",
  "groups.account.anyHint_one": "Pool order · {count} account",
  "groups.account.anyHint_other": "Pool order · {count} accounts",
  "groups.account.missing": "Account unavailable",
  "groups.account.skipped": "Skipped until it is available again or you pick another account",
  // --- Where the next request goes. "Current" marks the target the group
  // would dispatch to right now; the rest say why a target is being skipped,
  // in the user's terms ("Paused", not "benched") and with the time it comes
  // back where that is known.
  "groups.route.current": "Current",
  "groups.route.limitUntil": "Limit reached · resumes {when}",
  "groups.route.pausedUntil": "Paused · resumes {when}",
  "groups.route.unavailable": "Unavailable",
  "groups.route.unresolved": "This model can't be reached anymore",
  "groups.route.noAccount": "No account can take this",
  "groups.dialog.accountLabel": "Account for {target}",
  // --- Picker: providers across the top, accounts down the side, models in
  // the middle. Each label names the region it heads, so the three read as one
  // path rather than three unrelated lists.
  "groups.dialog.providersLabel": "Providers",
  "groups.dialog.accountsLabel": "Accounts",
  "groups.dialog.accountsEmpty": "No accounts",
  "groups.dialog.railEmpty.title": "No accounts here",
  "groups.dialog.railEmpty.body": "Bind one on the {page} page and it shows up here.",
  "groups.dialog.pickAccount": "Pick an account to see what it can run.",
  "groups.dialog.searchPlaceholder": "Search models",
  "groups.dialog.modelsEmpty": "This account lists no models.",
  "groups.dialog.addModelOn": "Add {model} on {account}",
  "groups.dialog.added": "Added",
  "groups.dialog.noMatches": "No models match \"{query}\"",
  "groups.dialog.moveUp": "Move {target} up",
  "groups.dialog.moveDown": "Move {target} down",
  "groups.dialog.moved": "{target} is now {position} of {total}",
  "groups.dialog.removeTarget": "Remove {target}",
  "groups.error.load": "Couldn't load your groups",
  "groups.error.name": "Enter a name",
  "groups.error.nameLength": "Use {max} characters or fewer",
  // Alias rules are the id rules — no spaces, no "/" — stated as the fix, not
  // as the constraint that was broken.
  "groups.error.slug": "Enter a slug",
  "groups.error.slugFormat":
    "Use 2-32 lowercase letters, digits and hyphens, starting and ending with a letter or digit",
  "groups.error.modelName": "Enter a model name",
  "groups.error.modelNameLength": "A model name can be at most {max} characters",
  "groups.error.modelNameWhitespace": "A model name can't contain spaces",
  "groups.error.modelNameDuplicate": "{name} is already a model of this group",
  "groups.error.modelsMax": "A group holds at most {max} models",
  "groups.error.modelNeedsTargets": "Every model needs at least one target",
  "groups.error.noActiveModel": "Add a model first — targets belong to a model",
  "groups.error.targetFormat": "Use a full model id in the form {example}",
  // A target may appear twice as long as the two entries use different
  // accounts, so the message says how to make the second one legal.
  "groups.error.targetDuplicate":
    "That model is already a target here on this account. Pick another account to add it again.",
  "groups.error.targetsMax": "A model holds at most {max} targets",
  "groups.error.save": "Couldn't save the group",
  "groups.error.delete": "Couldn't delete the group",

  // --- API keys -----------------------------------------------------------
  // --- CLI section + Access › Devices (docs/cli.md, docs/admin-ui.md) ------
  "cli.title": "CLI",
  "cli.devices.title": "CLI devices",
  "cli.devices.column.name": "Name",
  "cli.devices.column.lastSeen": "Last seen",
  "cli.devices.column.created": "Created",
  "cli.devices.column.keys": "Keys",
  "cli.devices.revoke": "Revoke",
  "cli.devices.revokeName": "Revoke {name}",
  "cli.devices.renameName": "Rename {name}",
  "cli.devices.revokeTitle": "Revoke \"{name}\"?",
  "cli.devices.revokeConfirm":
    "It is removed, stops connecting within the hour and can only come back by signing in again.",
  "cli.devices.revokeConfirmKeys":
    "It is removed, stops connecting within the hour and can only come back by signing in again. The {count} API key(s) it created are revoked with it.",
  "cli.providers.title": "CLI providers",
  "cli.providers.column.provider": "Provider",
  "cli.providers.column.state": "State",
  "cli.providers.column.models": "Models",
  "cli.providers.column.device": "Device",
  "cli.providers.connected": "Connected",
  "cli.providers.offline": "Offline",
  "cli.providers.model.count_one": "{count} model",
  "cli.providers.model.count_other": "{count} models",
  "cli.providers.noModels": "No models reported yet",
  "cli.providers.editName": "Edit {name}",
  "cli.providers.removeName": "Remove {name}",
  "cli.providers.removeTitle": "Remove \"{name}\"?",
  "cli.providers.removeConfirm": "Requests to {slug}/… stop resolving immediately.",
  "cli.providers.empty.title": "No CLI providers yet",
  "cli.providers.empty.body":
    "Register a local endpoint with kano-proxy tunnel add, then run kano-proxy tunnel start. Sign the machine in first from Access › Devices.",
  "cli.edit.title": "Edit CLI provider",
  "cli.rename.deviceTitle": "Rename device",
  "cli.rename.label": "Display name",
  "cli.empty.title": "Bring your local models",
  "cli.empty.body":
    "Install the kano-proxy CLI and sign this machine in — anything OpenAI- or Anthropic-compatible running on it becomes a provider here, with no public address.",
  "cli.empty.install": "Install",
  "cli.empty.thenRun": "Then sign the machine in",
  "cli.empty.releases": "All platforms and checksums are on GitHub Releases",
  "cli.error.load": "Couldn't load your CLI devices",
  "cli.error.loadProviders": "Couldn't load your CLI providers",
  "cli.error.revoke": "Couldn't revoke the device",
  "cli.error.rename": "Couldn't rename the provider",
  "cli.error.renameDevice": "Couldn't rename the device",
  "cli.error.remove": "Couldn't remove the provider",
  "cli.error.settings": "Couldn't change the provider's setting",
  // The rename landed; only the PATCH on its account row failed.
  "cli.error.saveEdits": "Provider renamed, but its request edits weren't saved.",
  // --- CLI authorize view --------------------------------------------------
  "cli.authorize.title": "Authorize CLI device",
  "cli.authorize.question": "Sign in the device \"{device}\"?",
  "cli.authorize.hint": "Only approve if you just ran kano-proxy login on a machine you control.",
  "cli.authorize.approve": "Approve",
  "cli.authorize.deny": "Deny",
  "cli.authorize.codeTitle": "Enter this code in your terminal",
  "cli.authorize.codeHint": "The code works once and expires in 10 minutes.",
  "cli.authorize.alreadyApproved": "This request was already approved on another page.",
  "cli.authorize.denied": "Request denied. Nothing was signed in.",
  "cli.authorize.missing": "This sign-in request is unknown or has expired. Run kano-proxy login again to get a fresh link.",
  "cli.authorize.goToApp": "Go to Access",
  "cli.authorize.error.approve": "Couldn't approve the request",
  "cli.authorize.error.deny": "Couldn't deny the request",

  // --- Access page (docs/admin-ui.md § Access page) --------------------------
  "access.title": "Access",
  "access.tab.keys": "Keys",
  "access.tab.devices": "Devices",
  "access.tab.connectors": "Connectors",
  "access.tab.connect": "Connect",
  "connectors.column.connector": "Connector",
  "connectors.column.key": "Key",
  "connectors.column.calls": "Calls",
  "connectors.column.lastUsed": "Last used",
  "connectors.column.firstUsed": "First used",
  "connectors.via": "via {account}",
  "connectors.failed": "· {count} failed",
  "connectors.stillActive": "still active",
  "connectors.stillActiveHint":
    "This launch key still exists: a session is running now, or a launch ended without revoking it. Revoke it on the Keys tab if no session is running.",
  "connectors.empty.title": "No connector use yet",
  "connectors.empty.body":
    "When kano-proxy agent launch starts Claude Code with a group that has an MCP account, each claude.ai connector it calls is listed here.",
  "connectors.error.load": "Couldn't load connector use",
  "keys.fromDevice": "from {device}",
  "keys.create": "Create key",
  "keys.namePlaceholder": "Key name",
  "keys.nameLabel": "Name",
  "keys.column.name": "Name",
  "keys.column.key": "Key",
  "keys.column.limit": "Spend",
  "keys.column.lastUsed": "Last used",
  "keys.editKey": "Edit {name}",
  "keys.dialog.editTitle": "Edit key",
  "keys.dialog.save": "Save changes",
  "keys.dialog.saveFailed": "Couldn't save the key",
  "keys.dialog.limitLabel": "Spend limit",
  "keys.dialog.limitOptional": "Optional",
  "keys.dialog.limitPlaceholder": "No limit",
  "keys.dialog.limitHint":
    "Requests stop once this key's estimated spend reaches the limit. Leave blank for no limit.",
  "keys.dialog.limitInvalid": "Enter an amount above zero, or leave it blank",
  "keys.dialog.intervalLabel": "Resets",
  "keys.dialog.interval.daily": "Daily",
  "keys.dialog.interval.weekly": "Weekly",
  "keys.dialog.interval.monthly": "Monthly",
  "keys.dialog.interval.total": "Never (all-time)",
  "keys.dialog.includeOauth": "Count subscription usage",
  "keys.dialog.includeOauthHint":
    "Include traffic through your connected subscriptions at their list prices. Custom endpoints always count.",
  "keys.dialog.currentSpend": "This key has spent {amount} in the current window.",
  "keys.revoke": "Revoke",
  "keys.revokeTitle": "Revoke this key?",
  "keys.revokeConfirm": "Anything using it stops working immediately.",
  "keys.empty.title": "No keys yet",
  "keys.empty.body": "Create one to start calling your models.",
  "keys.created.title": "Key created",
  "keys.created.body": "Copy it now — it won't be shown again.",
  "keys.connect.title": "Connect a client",
  "keys.connect.openai": "OpenAI-compatible",
  "keys.connect.anthropic": "Anthropic-compatible",
  "keys.connect.protocols": "Protocols",
  "keys.connect.protocolsValue":
    "The OpenAI base serves Chat Completions and the Responses API (what the Codex CLI speaks). The Anthropic base serves Messages.",
  "keys.connect.auth": "Authorization",
  "keys.connect.authValue": "Send your key as a bearer token or as {header}",
  "keys.connect.modelHint": "Use model ids in the form {example}",
  "keys.error.load": "Couldn't load your keys",
  "keys.error.create": "Couldn't create the key",
  "keys.error.revoke": "Couldn't revoke the key",

  // --- Changelog ----------------------------------------------------------
  "changelog.title": "What's new",
  "changelog.currentShort": "Current",
  /* Long form of the badge above, rendered sr-only: a screen reader listing
     tags out of context gets "Current" with nothing to be current *of*. */
  "changelog.current": "You're on this version",
  "changelog.updateAvailable": "{version} is available",
  "changelog.noNotes": "No notes for this release.",
  "changelog.empty.title": "No releases yet",
  "changelog.empty.body": "Release notes show up here once the first one is published.",
  "changelog.unavailable.title": "Release notes unavailable",
  "changelog.unavailable.body": "This deployment isn't set up to show release notes.",
  "changelog.error.load": "Couldn't load release notes",

  // --- Login --------------------------------------------------------------
  "login.signIn": "Sign in",
  "login.lede": "Continue to your account.",
  "login.google": "Continue with Google",
  "login.pitch.title": "One endpoint for every coding agent.",
  "login.pitch.body":
    "Connect the AI subscriptions you already pay for, then point any OpenAI- or Anthropic-compatible client at a single URL.",
  "login.copyright": "© {year} {name}",
  "login.error": "Couldn't sign you in",
  "login.signedInAs": "Signed in as",

  // --- Usage notice (docs/admin-ui.md § Usage notice page) -----------------
  // Changing these words means changing USAGE_NOTICE_DATE in the API
  // (auth/notice.rs) in the same commit, so everyone is asked again.
  "notice.title": "Before you continue",
  "notice.lede": "Kano Proxy is an unofficial, independent project. Read this once. We ask again only when it changes.",
  "notice.affiliation.lead": "Not affiliated.",
  "notice.affiliation.body":
    "Kano Proxy is not affiliated with or endorsed by Anthropic, OpenAI, Google or xAI. Their names and marks belong to them.",
  "notice.signIn.lead": "It signs in like the official tools.",
  "notice.signIn.body":
    "To use a subscription account, Kano Proxy signs in and sends requests the way each provider's own command-line tool does. Doing this outside the provider's app may break that provider's terms.",
  "notice.restricted.lead": "Accounts can be restricted.",
  "notice.restricted.body":
    "Providers have limited, suspended and permanently banned accounts used this way, without warning.",
  "notice.ownAccounts.lead": "Use your own accounts.",
  "notice.ownAccounts.body":
    "Connect only accounts you hold and judge you may use this way. Most providers forbid sharing an account or reselling access. If you do, that is your responsibility.",
  "notice.endpoints.lead": "Endpoints can stop working.",
  "notice.endpoints.body":
    "The provider endpoints Kano Proxy uses are not publicly documented and can change at any time.",
  "notice.asIs.lead": "Provided as is.",
  "notice.asIs.body":
    "The software and service come without warranty. You are responsible for the accounts and keys you connect and how you use them.",
  "notice.agree": "I have read this notice.",
  "notice.agreeTo": "I have read this notice and agree to the",
  "notice.continue": "Agree and continue",
  "notice.signOut": "Sign out",
  "notice.updated": "Notice updated {date}",
  "notice.error.changed": "This notice changed while the page was open. Read it again before you agree.",
  "notice.error.save": "Couldn't save your answer. Try again.",
} as const
