---
title: Providers
description: What the Providers page in Kano Proxy does, connecting subscription accounts, custom endpoints and local models, reading account status and usage windows, ordering the account pool, and removing fast mode or hiding Claude Code identity from requests.
---

# Providers

Providers is where you connect the accounts and endpoints that answer your requests. Every model you can call comes from something connected here.

There are three kinds:

- **Subscription accounts.** Claude Code, Codex, Grok, Antigravity and OpenCode Go. You sign in to a subscription you already pay for.
- **Custom endpoints.** Any OpenAI- or Anthropic-compatible API you hold a key for.
- **CLI providers.** A model server on your own machine, connected through the `kano-proxy` CLI.

## What is on the page

### Header

- The tabs narrow the page to one section: **All**, one tab per subscription provider, **Custom** and **CLI**. **All** shows every section stacked. Each tab shows how many rows its section holds; **All** shows the total once every section has loaded.
- The refresh button reloads every section and asks each account for fresh usage. Without it, usage refreshes every 2 minutes while the page is open.

### Subscription accounts

Each provider has its own card with one row per account. Accounts of one provider form a pool: requests for that provider go to the first usable account, and move down the list when it cannot take them. [How requests are routed](/reference/routing) has the full rules.

A row shows:

- **The account name.** The email or username the provider reports, or a name you gave it in **Edit account**. A renamed account still shows the provider's identity underneath.
- **Primary.** The first account in the pool's order. It keeps this badge while it is limited or paused, so you can see that traffic has moved away from it.
- **The plan**, such as `Pro plan`, when the provider reports one. Claude uses Anthropic's names since October 30, 2026: the old Max 5x reads `Max plan` and the old Max 20x reads `Ultra plan`.
- **A status**, always with a word beside the dot:

| Status | Meaning |
|--------|---------|
| **Active** | The next request for this provider goes here. |
| **Standby** | Usable. It takes requests when the accounts above it cannot. |
| **Limit reached** | A usage window is at 100%. It is skipped until that window resets. |
| **Paused** | The provider rejected a recent request, for example with a rate limit. It is skipped until the pause ends. |
| **Sign-in expired** | The stored sign-in no longer works. The row keeps this status until a request through the account succeeds again or you sign in again, including between the retries Kano Proxy makes every five minutes. On your own account the row shows **Sign in again** beside the status. An account shared with you never shows this status, even when its sign-in expired: only its owner sees it and can sign in again. |
| **Active · no Fable** | Claude Code only. The next request goes here, but it cannot take Fable requests right now: the seat has no Fable, or its **Fable** bar is full. |
| **Active · Fable** | Claude Code only. Fable requests go here, because the account above it cannot serve them. |
| **Needs attention** | The server sent a status this version of the page does not know. |

- **On credits**, a badge beside the status. A Codex account shows it while it takes requests only because it spends paid credits.
- **Sign-in ends in …**, a badge beside the status on your own account, with **Sign in again** next to it. The account still works until the time shown; hover the badge for the exact time. Sign in again before then and nothing is interrupted. On Claude Code the badge appears seven days before the sign-in ends, because Claude states that date when you sign in. On every provider it also appears when the provider refuses to renew a sign-in that still works for now: at most four hours ahead on Claude Code, an hour on Grok, and five minutes or less on the others. A Claude Code account signed in before Kano Proxy recorded that date shows the seven-day notice only after you sign in to it again.
- **Couldn't read usage**, a short note beside the status when the last usage check failed. Hover it to see the provider's error. The bars keep the last values that were read. The note is not shown on accounts shared with you, on **Sign-in expired** rows, or for check errors that leave requests working, such as a rate limit on the usage check itself.
- **Usage bars**, one per usage window the provider reports, such as **5h** and **Week**, each with the percentage used and when it resets. A verified Claude Ultra account has no 5-hour limit, so it shows only its weekly bars. Antigravity shows **Gemini 5h** and **Gemini Week**, then **Argon Week** on Google AI Pro, where Gemini 4 Argon has its own weekly quota, then **Other 5h** and **Other Week**. Each of these bars covers one group of models. A full one blocks only the models in its group, so the account's status does not change. A bar without a group name, such as **Week**, covers every model: a full one turns the row **Limit reached**. A new account has no bars until it is used. On a **Sign-in expired** account the bars are dimmed: they show the last usage that was read.
- **Today's pace**, a thin mark on a bar of a day or longer, such as **Week**. It shows how much of the window you would have used by the end of today if you spread it evenly: on the fourth day of a week it sits at 57%. The same number follows the reset time, as **Today's pace 57%**. A bar that runs past the mark is being used faster than that. The mark is only a guide: it never changes the bar's color, the status or which account takes requests. 5h bars, Grok's **Week** and OpenCode Go's **Month** have no mark. Hover a bar, or tap it on a phone, to see the mark explained. Each account's days start at the time its own limit resets, so the mark reads 100% through the last 24 hours before a reset. In **Settings › General › Usage pace** you can hide the mark, spread the week over weekdays only (on a weekend the mark then stays where Friday left it), or start every day at a fixed hour instead of **Reset time**. Those choices are kept in this browser only.
- **Credits**, a row under the bars when Codex or Antigravity reports a credit balance, such as `1,500 left` or `Unlimited`. A Codex account that has credits without a balance shows `Available`. A balance has no total, so it has no bar.

### Custom endpoints

One row per custom endpoint: its name, its format (**OpenAI** or **Anthropic**), the **Model prefix** its ids use (such as `mygw/*`), the base URL (**Endpoint**), a masked key (**Key**) and a status, **Active** or **Paused**. An OpenAI-format endpoint set to **URL** or **Off** for token counting also shows a **Token count** line; the default **Estimate** mode keeps the row compact. A custom endpoint has no usage windows to show.

### CLI providers

One row per local model server registered from the CLI: its name and prefix, format, **Connected** or **Offline**, how many models it last reported, and the device it was registered from. There is no add button here. You register a server from the terminal; see [Local models](/cli/local-models).

Where your [team](/app/team) shares CLI providers with you, they follow your own rows with **Shared by** and the teammate's name. Their requests run on that teammate's machine, so they work only while it is **Connected**. They show no device and have no actions: only their owner can change them.

### Sharing with your team

Every account, custom endpoint and CLI provider of yours that your team shares carries a **Sharing with** switch under its tags, followed by the team's name. Turn it off to keep it to yourself for a while, and back on when the team may use it again. While it is off, the line reads **Off since** and the date. Adding something to the team or removing it happens on the Team page, not here.

### Edit mode

Rows show identity and usage only. The one exception is **Sign in again** on your own accounts whose sign-in expired or is about to. In edit mode every one of your own accounts shows it. To change anything else, choose the pencil in a section's header (**Edit Claude Code**, **Edit Custom endpoints**, **Edit CLI providers**, and so on). The pencil appears once the section has at least one row. It reveals the actions on every row of that section. Choose it again, now a check, to close them. The plus button is hidden while edit mode is open.

Edit mode adds the row actions and nothing else, so a card keeps its height. On each of your own accounts the pencil (**Edit**) opens **Edit account**: the account's name and its checkboxes, described in [Request edits](#request-edits). Custom endpoints and CLI providers keep theirs in their own **Edit** dialog. A pool always uses its accounts in order; [How requests are routed](/reference/routing) has the rules.

### Request edits

Request edits are up to three checkboxes per account that change what Kano Proxy sends to it. Each account has its own, so two Claude Code accounts can be set differently. All are cleared by default. Changes are saved when you choose **Save changes** in the dialog.

**Remove fast mode** sends requests at standard speed. Claude bills fast mode to usage credits, even when plan limits are left. Codex fast mode uses up plan limits faster.

**Hide Claude Code identity** removes Claude Code's identity line, `You are Claude Code, Anthropic's official CLI for Claude.`, from system prompts. It also removes the line's two Claude Agent SDK versions: `You are Claude Code, Anthropic's official CLI for Claude, running within the Claude Agent SDK.` and `You are a Claude agent, built on Anthropic's Claude Agent SDK.` Claude Code puts this line in every request. When it calls another provider's model through Kano Proxy, the line reaches that provider too, so every account has this checkbox. On Claude Code accounts, Kano Proxy also stops adding the line itself. Without it, Claude may refuse requests or bill them to usage credits. The checkbox also removes the two markers that tell the upstream a request comes from Claude Code: the `x-anthropic-billing-header` block Claude Code 2.1.319 puts first in the system prompt, and the `claude-code-20250219` beta on a custom Anthropic endpoint. Anthropic bills usage by those markers: on a custom Anthropic endpoint that only has free Console credits, this checkbox is what lets Claude Code spend them. On Antigravity accounts the checkbox also rewrites the few system-prompt sentences Google answers with a false `429`, keeping their meaning.

**Keep prompt cache for 1 hour** makes every prompt cache point in a request last an hour. Claude Code chooses how long its cache lasts on each request, and often asks for the 5-minute default. A conversation that pauses for longer than that pays to cache its whole history again. With the box selected, every cache point the client marked is sent with a 1-hour lifetime instead, and Kano Proxy adds none the client did not mark. Requests that come in on the OpenAI format carry no cache points of their own, so Kano Proxy places them; with the box selected, those last an hour too. A custom endpoint that does not support the 1-hour cache may refuse requests while the box is selected. Writing a 1-hour cache costs twice the normal input price, against 1.25 times for 5 minutes, and reading it costs the same. It pays off when you often pause for more than five minutes, and makes one-off requests cost more. Codex has no such box: when you sign in with ChatGPT, Codex already keeps its cache with no time limit.

Where the boxes are, in edit mode:

- **Claude Code** accounts: all three boxes, under **Requests** in the account's **Edit account** dialog (the pencil on its row in edit mode).
- **Codex** and **OpenCode Go** accounts: **Remove fast mode** and **Hide Claude Code identity**, in the same place.
- **Grok** and **Antigravity** accounts: **Hide Claude Code identity** only, in the same place. Kano Proxy never sends fast mode to these providers.
- Each custom endpoint: **Remove fast mode**, **Hide Claude Code identity**, **Keep prompt cache for 1 hour** (Anthropic format only), and **Custom request fields (JSON)** in the endpoint's **Edit** dialog, on its **Request** tab.
- Each CLI provider: the same controls as a custom endpoint, in the provider's **Edit** dialog.

A selected box shows a tag: **Fast mode removed**, **Claude Code identity hidden** or **Cache kept 1 hour**; a custom endpoint or CLI provider with custom request fields saved shows **Custom request fields**. A subscription account shows tags on its row, after its status and plan. A custom endpoint shows them beside its status and format, under its name. A CLI provider shows them beside its prefix and format. Tags stay visible with edit mode open or closed.

Each account applies only its own edits. When a request moves on to the next account in the pool, or a [group](/app/groups) falls back from one provider to another, the next account applies its own edits. With an edit set, a provider may answer differently or refuse the request.

An account shared with you follows its owner's edits only. Its row shows the owner's tags (including **Custom request fields** when set, without revealing the JSON) and no controls: only the owner can change them, on their own Providers page.

### Custom request fields {#request-body-fields}

Custom endpoints and CLI providers (both OpenAI and Anthropic formats) have a **Custom request fields (JSON)** editor in the **Request** tab of their **Edit** dialog. It lets you merge arbitrary top-level JSON fields into every generation request sent to that endpoint — useful for vendor-specific parameters such as prompt cache retention, provider routing hints, or chat-template options. Leave it empty to send requests unchanged.

#### Format and merge rules

- **Valid JSON object**, up to 16 KiB serialized. Any JSON value types are allowed (strings, numbers, booleans, `null`, nested objects and arrays). `{}` clears the setting.
- **Merged last, top-level overwrite.** Fields are written into the outgoing JSON body after Kano Proxy's own conversions and request-edit switches, right before the upstream HTTP call. If a key already exists on the request, your value overwrites it (`null` is sent as `null`, not removed).
- **No blocked keys and no silent retries.** Kano Proxy does not block field names and does not retry on `400`. If an upstream or a specific model rejects a field, you see the upstream `400` directly. When one vendor supports a field only on some models, add a second custom endpoint for the models that should not receive it.
- **Generation requests only.** Applied to `/chat/completions` and `/v1/messages` calls (including converted requests from `/anthropic`, `/openai/v1/chat/completions` and `/openai/v1/responses`). Never applied to `count_tokens` or audio transcriptions.

#### Template variables

Strings anywhere inside your JSON object — standalone values, embedded inside longer strings, or inside nested objects and arrays — can use template variables. Client messages and prompts are never scanned for variables.

| Variable | Meaning | When unavailable |
| --- | --- | --- |
| `{{session_id}}` | Stable conversation id derived from the request (`prompt_cache_key` on OpenAI/Responses requests, or `metadata.user_id` on Anthropic requests such as Claude Code). Normalized to at most 64 characters: a Claude Code `_session_<uuid>` suffix becomes the 36-character UUID, other values ≤ 64 characters pass through as-is, and longer strings become a deterministic 64-character SHA-256 hex digest. | Any string containing `{{session_id}}` is omitted along with its object key (or array item), instead of sending an empty string or literal placeholder. A non-empty nested object or array emptied by omissions is omitted too; explicit `{}` or `[]` literals are kept. |

#### Examples

Extend prompt cache retention on an OpenAI-compatible provider (such as Venice) while passing each Claude Code session's id as `prompt_cache_key`:

```json
{
  "prompt_cache_key": "{{session_id}}",
  "prompt_cache_retention": "24h"
}
```

Disable a vendor's default injected system prompt alongside cache settings:

```json
{
  "prompt_cache_key": "cc-{{session_id}}",
  "prompt_cache_retention": "24h",
  "venice_parameters": {
    "include_venice_system_prompt": false
  }
}
```

## Common tasks

### Connect a subscription account

1. Choose the plus button (**Add account**) in the provider's card. The dialog opens with a short warning: using a subscription account outside the provider's own app may break its terms. Its **Risks and terms** link opens [Risks and terms](/guide/risks).
2. Choose **Continue**. The provider's own sign-in page opens in a new tab. If your browser blocked it, choose **Open sign-in page**. Finishing or closing the dialog closes that tab too. Claude Code's page does not allow this, so close it yourself.
3. Finish the sign-in the way the dialog describes for that provider:
   - **Claude Code.** Approve access, copy the authorization code you are given, paste it into the dialog, then choose **Finish**.
   - **Codex**, **Grok** and **OpenCode Go.** Enter the code the dialog shows on the page that opened, then approve. The dialog notices on its own after a few seconds; **I've approved it** checks right away.
   - **Antigravity.** Approve access. Google then sends you to a `localhost` address that does not load. That is expected. Copy that address from the browser's address bar, paste it into the dialog, then choose **Finish**.

OpenCode Go asks which workspace to use on its approval page: pick the one that holds the Go subscription. Some of its models, such as DeepSeek V4, also need the **Global** region turned on in OpenCode under **Settings › Privacy › Regions**. If OpenCode's **Use balance** setting is on, turn it off unless you want requests sent just as a limit is reached to be paid from your balance.

The new account goes to the top of the pool and becomes **Primary**. You can connect several accounts of the same provider.

If you already hold tokens for an account, **Enter tokens manually** takes an access token, an optional refresh token and an optional label instead. For OpenCode Go, an API key from its console works as the access token.

### Fix an expired sign-in

1. On the row that reads **Sign-in expired**, or that shows **Sign-in ends in …**, choose **Sign in again**. You do not need edit mode.
2. Sign in with the same account, as in [Connect a subscription account](#connect-a-subscription-account). **Enter tokens manually** is not offered here.

The account keeps its place in the order, its name and its group settings. Kano Proxy compares the two when both carry an email or an account id. A different account then fails, and the dialog names both accounts. When they cannot be compared, the new sign-in replaces the old one, so make sure it is the same account.

You can also sign in again to an account that still works: open edit mode with the pencil in the provider's card, and **Sign in again** appears on each of your own accounts. Do this to renew a sign-in before it ends, or to make an older Claude Code sign-in show when it ends.

### Change the order of a pool

1. Choose the pencil in the provider's card.
2. Use **Move up** and **Move down** on a row. The order is saved at once.

The top row is **Primary** and is tried first. Order matters only between usable accounts: a limited or paused account is skipped wherever it sits.

### Resume a paused account

1. Choose the pencil in the provider's card.
2. Choose the play button (**Resume**) on the paused row.

The account takes requests again right away. If the provider rejects it again, it is paused again. Resume does not appear for **Limit reached**: a full usage window is a limit set by the provider, and only its reset clears it.

A **Sign-in expired** row is paused for five minutes each time the provider rejects it, and shows **Resume** while that pause runs. Resuming does not bring the sign-in back. It makes Kano Proxy try the account on the next request instead of waiting out the pause, which is worth doing when you think the failure was temporary. The row keeps reading **Sign-in expired** until a request succeeds; if none does, use **Sign in again**.

Resume is offered only on your own accounts. A paused account shared with you is resumed, or signed in again, by its owner.

### Remove fast mode or hide Claude Code identity

For a subscription account:

1. Choose the pencil in the provider's card.
2. Choose the pencil (**Edit**) on the account's row.
3. Under **Requests**, select **Remove fast mode**, **Hide Claude Code identity** or **Keep prompt cache for 1 hour**, then choose **Save changes**. The matching tag appears on the row.
4. Choose **Done** to close edit mode.

Each account has its own dialog, so repeat steps 2 and 3 for every account you want to change. For a custom endpoint, choose the pencil in the **Custom endpoints** card, then the pencil on the endpoint's row, and use the **Request** tab. For a CLI provider, choose the pencil in the **CLI providers** card, then the pencil on the provider's row. Clear a box the same way to undo it.

### Let a Codex account use credits after its limits

1. Choose the pencil in the **Codex** card.
2. Choose the pencil (**Edit**) on the account's row.
3. Under **Credits**, select **Use credits after limits**, then choose **Save changes**.

The box appears only on your own accounts that report credits. Once selected, it stays in the dialog even after the credits run out, so you can always clear it.

Credits are spent only after the plan's limits run out. While the account runs on credits, it reads **Active** or **Standby** instead of **Limit reached**, with **On credits** beside the status. Clear the box to stop.

### Rename or remove an account

In edit mode, the pencil on a row (**Edit**) opens **Edit account**. Its **Name** sets a display name. Leave it blank to go back to the provider's own, which the empty field shows. Renaming changes nothing about routing.

The trash button (**Remove**) asks for confirmation, then deletes the account. Requests stop using it immediately. Adding it back means signing in again.

Edit and Remove appear only on your own accounts.

### Add a custom endpoint

1. In the **Custom endpoints** card, choose the plus button (**Add endpoint**).
2. Choose the **API format**: **OpenAI** or **Anthropic**. It cannot be changed later.
3. Enter a **Name**. The **Model prefix** is filled from it. Your models from this endpoint are called `<prefix>/<model>`.
4. Enter the **Base URL**. It must start with `https://`. Requests go to:
   - OpenAI format: include `/v1` yourself, for example `https://api.example.com/v1`. Requests go to `<base>/chat/completions`.
   - Anthropic format: leave `/v1` out. Requests go to `<base>/v1/messages`.
5. Enter the **API key**. It is stored encrypted and never shown again.
6. Under **Models**, choose **Load automatically** to read the list from the endpoint, or **Enter manually** and type one model id per line.
7. Optionally choose **Test connection** to check the address and key before saving.
8. Choose **Add endpoint**.

A base URL that points at a private network address, `localhost`, or this proxy's own host is rejected. For a server on your own machine, use the CLI instead.

**Token counting** appears only for the OpenAI format (Anthropic-format endpoints already forward `/v1/messages/count_tokens` to their base URL). Choose one of three modes:

- **Estimate (default):** counts text, tool schemas, documents and image dimensions in-process with `o200k_base` so Claude Code's `/context` works with no upstream call (~10–15% variance on non-OpenAI models).
- **URL:** forwards to an Anthropic-compatible `/v1/messages/count_tokens` address that you provide (used exactly as typed).
- **Off:** answers `0` without calling upstream.

You can add up to 20 custom endpoints and CLI providers together.

### Edit, test or remove a custom endpoint

In edit mode each custom row has:

- The play button (**Resume**), shown only on a **Paused** endpoint. The endpoint takes requests again right away.
- **Test**, which sends a probe to the endpoint and shows the result on the row.
- The pencil (**Edit**), which opens the same form. Leave **API key** blank to keep the stored key. Its **Request** tab holds **Remove fast mode**, **Hide Claude Code identity** and, on an Anthropic-format endpoint, **Keep prompt cache for 1 hour**, described in [Request edits](#request-edits).
- The trash button (**Remove**), which deletes the endpoint and its key after you confirm. Requests to `<prefix>/…` stop resolving.
- **Move up** and **Move down**, which change only the display order on this page. They do not affect routing.

Changing the **Model prefix** of an existing endpoint opens a confirmation first. It lists the group targets that will be rewritten to the new prefix. Clients that still call the old prefix fail with an invalid model error until you update them.

### Rename or remove a CLI provider

In edit mode, the pencil on a CLI provider's row (**Edit**) opens its **Display name** and its request edits. The trash button (**Remove**) asks for confirmation, then removes the provider. Requests to `<prefix>/…` stop resolving immediately.

## Related pages

- [Models](/app/models): every model id the connected providers offer.
- [Groups](/app/groups): your own model names with a failover order across providers and accounts.
- [Team](/app/team): share your accounts and endpoints with teammates, and use theirs.
- [How requests are routed](/reference/routing): how a request picks an account, and when it moves on.
- [Local models](/cli/local-models): connect a model server on your own machine.
- [Claude Code](/agents/claude-code): point Claude Code at the proxy.
