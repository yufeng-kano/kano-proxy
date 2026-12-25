---
title: Team
description: Share your provider accounts and custom endpoints with a team, decide who may use each one and how much, and see who used what.
---

# Team

**Team** lets a group of people lend each other the provider accounts they connected. Everyone on the team can share their own accounts and custom endpoints, and the others call them with their own API keys.

What you share is **your pool**, and only you decide who may use it and how much. Each share is **Restricted** (only the teammates you give a limit) or **Public** (every teammate). The team owner runs the team, inviting and removing people, but has no say over anyone's pool and, like everyone else, uses a teammate's share only once that teammate allows it.

You can own one team or belong to one team at a time. Owning a team counts as belonging to it.

## What is on the page

**Without a team**, the page lists the invitations waiting for your Google account, each with **Accept** and **Decline**. With none, it says so. **New team** in the header starts your own.

**With a team**, the team name at the top opens a menu with **Refresh**, and **Delete team** for the owner or **Leave team** for a member. Under it are tabs, and each tab has its own button in the header:

- **Pool** (the default), with **Share**: your own shares and every share you may use, and the limits teammates gave you.
- **Members**, with **Invite** for the owner: who is in the team, and the limits you give each of them. The owner sees what each person shares; a member sees only their own.
- **Usage**, for the owner only, with a **Today** / **7 days** / **30 days** range: who used how much.

The page remembers the tab in its address, so a reload stays on it.

## Create a team

1. Open **Team** in the sidebar.
2. Choose **New team**.
3. Enter a **Team name** and choose **Create team**.

## Invite a member

1. On the **Members** tab, choose **Invite**.
2. Enter their **Email address** and choose **Create invite**.

There is no link or code to send. The invitation appears on the **Team** page of whoever signs in with that Google account, and they choose **Accept** or **Decline** there. It expires after 30 days, and you can **Revoke** it from the members table before then. Someone who already belongs to a team has to leave it before they can accept yours.

## Share accounts and endpoints

Anyone on the team can share, the owner and every member alike.

1. Choose **Share** in the header of the **Pool** tab, or on the **Members** tab choose **Edit** on your own row, then **Shares**.
2. Tick what the team may use, then choose **Save**.

The dialog opens with a warning: most providers' terms forbid sharing a subscription account, and whether sharing yours is allowed is your responsibility. Its **Risks and terms** link opens [Risks and terms](/guide/risks).

The dialog lists only what is yours:

- **Accounts** of the built-in providers: Claude Code, Codex, Grok, Antigravity and OpenCode Go. OpenCode's terms forbid making an account available to anyone else, so read [Risks and terms](/guide/risks) before you share one.
- **Custom endpoints**. Teammates call an endpoint by its prefix and see its name, format and models. They never see its URL or key.
- **CLI** providers. Teammates call one by its prefix like an endpoint and see its name, format, the models you chose to expose and whether it is connected, never your device's name. They can call only those models. Their requests run on your machine through your `kano-proxy` tunnel, and your local server sees them. It works only while your machine is on and the tunnel is connected.

If you have nothing to share yet, connect an account or add an endpoint on [Providers](/app/providers) first.

Teammates never see the credentials of a shared account. They see its label, its status and their own limits on it.

### Restricted or Public

A new share starts **Restricted**: nobody else can use it yet. You open it in one of two ways:

- **Give a teammate a limit** that covers it, on the **Members** tab ([Give a teammate access](#give-a-teammate-access)). Only the teammates you gave a limit can use it, and a teammate without one does not even see it.
- **Make it Public** with the **Access** control on its row of the **Pool** tab. Every teammate can use it right away. Your caps still bound everyone, and a limit you gave someone still bounds them.

Switching takes one click and asks nothing. Switching back to **Restricted** keeps every limit; whoever holds none loses the share on their next request. This applies to the team owner exactly as to anyone else.

### The prefix of a shared endpoint

A shared endpoint keeps your prefix. If you share an endpoint called `lab`, teammates call `lab/<model>`. A shared CLI provider works the same way, and the rules below hold for both: a team holds each prefix once, whether an endpoint or a CLI provider holds it.

- A team holds each prefix once. If someone else already shares an endpoint with the same prefix, **Save** is refused and nothing is saved. The dialog marks the endpoint and names who shares that prefix. Untick it to share the rest, or rename its prefix on [Providers](/app/providers) and share it again. A CLI provider's prefix can't be renamed, so untick it.
- A teammate who has their own provider with the same prefix keeps using their own. On their page the shared endpoint reads **Unavailable**.
- If a teammate later renames their own endpoint to a prefix a share already uses, both shares stop working and read **Unavailable** for everyone. Neither one wins. Rename either endpoint on [Providers](/app/providers), or remove one from the team, and the other works again. Turning one off does not end the tie: an endpoint that is off still holds its prefix.

### Turn sharing off for a while

Each of your shares has a **Sharing** switch. Turn it off when you want an account to yourself for a while, and back on when the team may use it again. It takes one click and asks nothing.

The switch is at the start of the **Status** cell on your rows of the **Pool** table. On [Providers](/app/providers), every account, endpoint and CLI provider of yours that is in the team has the same switch under its tags, reading **Sharing with** and the team name.

While a share is off:

- Nobody else can use it. It leaves their pool, their models and their groups, and requests move on to their next account.
- You use it as your own account, and what you do with it never shows in the team's usage.
- Everything else stays: the share itself, its Restricted or Public setting, the limits that name it, your team caps, and an endpoint's prefix, which nobody else can share in the meantime.
- Teammates see it as **Sharing off**, with who turned it off and when. Only you can turn it back on. The team owner cannot change your switch; they can still remove the share from the team.

Turn it back on and it works for the team again right away. A teammate who reordered their accounts while it was off may find it in a slightly different place in their order.

### Remove a share

Untick a row in the dialog and choose **Save**, or choose the trash icon (**Remove from the team**) on its row in the **Pool** table. It leaves the team right away, along with its team cap and every limit that names it. The confirmation says how many limits go with it. To keep the share and only pause it, turn its switch off instead.

The team owner can also take anyone's share out of the team with the same trash icon, or on the **Members** tab with **Edit** on that member's row, then **Shares**, which lists what they share with a **Remove** on each. The owner cannot add to someone else's shares or turn them off: only the sharer can.

## The Pool tab

One table lists your own shares first, then each teammate's shares you may use, grouped by who shared them. A teammate's Restricted share that none of your limits covers is not listed; the team owner sees every share, so they can remove any.

- **Account**: the account or endpoint name.
- **Provider**: the provider, or **Custom** or **CLI** with the prefix, such as `lab/*`.
- **Shared by**: who shared it, with **You** on your own.
- **Access**: **Restricted** or **Public**. On your own rows it is the control that switches it.
- **Status**: whether you can use it right now, with a line saying why when you cannot, and the team cap underneath.
- **Members with access** (your own rows): **Everyone** on a Public share; on a Restricted one, the teammates your limits let use it. Hover, focus or tap the names to see which limit gives each person access. It reads **No members yet** when nobody's limit covers it, and notes a member who has their own provider with that prefix.

The statuses:

| Status | Meaning |
|---|---|
| **Active** | You can use it. |
| **Limit reached** | A limit of yours on the whole account is used up. The line says when it resets. |
| **Cap reached** | Its team cap is used up. The line says when the cap resets. |
| **No access** | It is Restricted and its sharer has not given you a limit on it. |
| **Unavailable** | You have your own provider with this prefix, or two shared endpoints use the same prefix. Neither of those two works until one is renamed or no longer shared. |
| **Sharing off** | Its sharer turned sharing off. Nobody else can use it until they turn it back on. |

Your own shares are always yours to use: no limit or cap ever applies to them.

The icons on a row: **Who used** shows who used the share (the owner sees it on every row, a sharer on their own), the pencil or **Set cap** edits the team cap (on your own rows), and the trash icon removes it from the team.

Under the table, **Your limits** lists every limit teammates gave you, with **Scope**, **Window**, **Usage** and **Next reset**. The scope names whose pool it is in, such as **Mina Chen's pool** or **Mina Chen's Claude Code**. A limit on a share that is off is marked **Sharing off**.

## Cap a share

A cap limits how much the rest of the team, the owner included, can use one of your shares in total. It never limits your own use. Only you can set, reset or remove the caps on your shares.

1. On your row in the **Pool** table, choose **Set cap**, or the pencil next to an existing cap.
2. Choose **Add a requests cap** or **Add a USD cap**. A share holds at most one of each.
3. Set the **Window**, the **Ceiling** and, unless the window is **Total**, the **Time zone** and **Next reset**.
4. Choose **Save changes**.

Every teammate who can see the share sees the cap and how much of it is used on the **Pool** tab, and so does their [Providers](/app/providers) page while they can use the share. A cap does not give anyone access: on a Restricted share a teammate still needs a limit from you. When a cap is full, the share is skipped for everyone but you until it resets. **Reset usage** in the same dialog starts the cap over now.

## Who used a share

**Who used** opens one row per person who can use the share now or used it in the range, with their requests, estimated spend and share of the spend, including people who have not used it yet. Choose a row to see its models. Switch the range between **Today**, **7 days** and **30 days**. The dialog also shows the team cap, if there is one.

The owner can open it on every share; a sharer on their own.

## Give a teammate access

On a Restricted share, a limit is what lets a teammate use it. Only the sharer writes limits in their pool: the limits you give are always on what you share, and nobody else, the team owner included, can add, change or remove them.

1. On the **Members** tab, choose **Edit** on the teammate's row, then **Limits**. The dialog is titled **Your limits for** and their name.
2. Choose **Add limit**.
3. Pick what the limit covers: **Your whole pool**, **One provider**, **One account** or **One model of an account**. For the last three, pick the provider, account or model next, from what you share.
4. Under **How much?**, choose what it **Counts**: **Requests**, **USD** or **Unlimited**. For Requests and USD, set the **Window** (**Day**, **Week**, **Month** or **Total**) and the **Ceiling**; unless the window is Total, also the **Time zone** and **Next reset**.
5. Choose **Add limit** to put it on the list, then **Save changes**.

**Your whole pool** also covers what you share later. **One provider** covers a built-in provider only; to limit a shared endpoint, use **One account** or **One model of an account**. A **One model of an account** limit alone lets that teammate use that account for that model only.

On a Public share a teammate needs no limit, but a limit you give them still applies there as a ceiling.

To give a teammate unrestricted use, add an **Unlimited** limit at the scope they should have. It has no ceiling and nothing to reset. Every teammate who can use a shared account also sees that account's own limits, such as 5h and Week, and on a Codex account its credit balance.

How limits combine:

- A request has to fit inside every limit that covers it, and inside every cap on the share. Overlapping limits are never summed.
- When one is used up, that account is skipped for that teammate and the request moves to the next account in their pool. If no account is left, the request fails the same way it would without a team.
- Limits and caps are the only request limits a team has. Kano Proxy adds no request quota of its own: beyond them, a request on a shared account is bounded only by that account's own usage windows and by any [spend limit](/app/access#spend-limits) on the key that sends it, as every request is.
- USD is the proxy's estimate from list prices, not a bill.
- The time zone starts at your browser's current UTC offset (UTC+8 in Taiwan), and you can change it. Schedules use that fixed offset and do not follow daylight saving time.

On the **Members** tab, the **Limits** column shows the limits you give each person in your pool, once you share something. It reads **No access** when you give them none; hover, focus or tap it to see each limit's usage, window and next reset. The owner also sees what each person shares; a member sees only their own shares there, and the **Pool** tab lists what they may use. The **Edit** menu holds **Limits** on everyone else's row when you share something, **Shares** on your own row (and, for the owner, on each row of someone who shares), and **Remove** for the owner.

## Edit or reset a limit

To change a limit:

1. Open the teammate's **Limits** and choose **Edit** on the row.
2. Change what it counts, its ceiling, window or next reset, then choose **Apply changes**.
3. Choose **Save changes**.

What happens to the usage already counted:

- A new ceiling keeps it.
- A new schedule keeps it until the first new reset, which the dialog shows before you save.
- Changing what the limit counts replaces the limit, so its usage starts from zero.
- The scope cannot be edited. Remove the limit and add a new one.

To start a limit over now, choose **Reset usage** on its row, then **Reset now**. Only that limit resets. Other limits, past records and the next scheduled reset stay as they were, and requests that began before the reset do not count against the new window. With unsaved edits pending, the button reads **Save and reset**: your edits are saved first.

Daily and weekly limits reset at the chosen time. On a new daily or weekly limit or cap on one of your built-in accounts, **Next reset** starts at that account's next daily or weekly turnover, taken from the reset its provider reports for the account's longest window (usually the week). From there the limit repeats on its own, so if the provider later moves the account's reset, edit the limit to match. Change it if you want another time. Monthly limits reset on the chosen day, or on the last day of a shorter month without moving later months. **Total** never resets on its own.

## The Usage tab

The owner's **Usage** tab shows the range chosen in the header in two tables: **By member**, with the team's total, and **By account**, with who shared each one and its **Who used** icon. Spend is an estimate.

## What members see on Providers

Shared accounts appear on each teammate's own [Providers](/app/providers) page, under their provider, marked with the sharer's name. Shared endpoints appear after their own custom endpoints. Model ids do not change: a teammate calls `claude-code/<model>` or `lab/<model>` with their own key, and the pool behind it holds their own accounts and the shared ones.

New shares sort below their own accounts. They can move a shared account up or down, and that order is theirs alone. A share that is turned off is not on their page until its sharer turns it back on, and a group that names it skips it in the meantime, marked **Account unavailable**. A shared account shows its own usage windows, such as 5h and Week, followed by the teammate's own used and ceiling — one bar per limit that covers it — and one **Cap** bar per team cap.

A shared account follows its sharer's request edits: **Remove fast mode**, **Hide Claude Code identity** and **Keep prompt cache for 1 hour**. The sharer sets them on that account's row on [Providers](/app/providers#request-edits), and they apply to every request sent to it. Teammates see which ones are on as tags on the row, and cannot change them.

## Leave, remove or delete

- **A member leaves**: team name menu, **Leave team**.
- **The owner removes a member**: on the **Members** tab, **Edit** on their row, **Remove**.
- **The owner ends the team**: team name menu, **Delete team**. The owner cannot leave otherwise.

When someone leaves or is removed, they take their shares with them, along with the caps and limits that name those shares; the limits they gave others and the ones given to them go too. The shared accounts drop out of everyone's pool on the next request. Deleting the team removes every share, cap and limit. Nobody's own accounts, keys or logs are touched.

## Related pages

- [Providers](/app/providers): connect the accounts and endpoints you want to share, and where teammates see shared ones.
- [Access](/app/access): your API keys and their spend limits.
- [Risks and terms](/guide/risks): what providers' terms say about sharing an account.
- [How requests are routed](/reference/routing): how the account pool picks the next account.
