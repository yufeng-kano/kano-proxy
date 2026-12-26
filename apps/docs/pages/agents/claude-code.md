---
title: Claude Code
description: Point Claude Code at Kano Proxy with one CLI command, or by hand with ANTHROPIC_BASE_URL and ANTHROPIC_AUTH_TOKEN, and choose which provider/model answers.
---

# Claude Code

Works fully: Claude Code speaks the Anthropic Messages API, which the proxy serves natively, and any connected provider can answer, not only Claude.

## Set it up with the CLI

With the [kano-proxy CLI](/cli/install) installed:

```console
$ kano-proxy login                      # once per machine
$ kano-proxy agent setup claude-code
```

1. For each of Claude Code's slots, Fable, Opus, Sonnet and Haiku, pick which models on your proxy answer, in order. Any provider works. The first one answers; the rest take over when it is benched or out of quota.
2. The CLI creates a model group named `claude-code`, mints an API key named after this machine, and writes an `env` block into `~/.claude/settings.json` that points at the group.
3. Start `claude`.

Keep the Haiku slot on a cheap model: Claude Code also runs its background work there, such as session titles.

::: details Why the CLI goes through a model group
Claude Code decides which features to enable from the model id it sees. The group's endpoint, `/g/claude-code/anthropic`, serves plain Claude ids such as `claude-opus-5`, even when the proxy routes them to another provider. So a slot can be answered by `antigravity` or `codex` first while Claude Code still sees a Claude id. See [Groups](/app/groups).

The CLI also turns on gateway model discovery, so every name in the group shows up in `/model`. It never writes `ANTHROPIC_MODEL`, so the default you save with `/model` sticks.
:::

To undo it, or to see what the CLI manages, see [Set up agents](/cli/agents). The group stays on the **Groups** page, where you can reorder or add fallback targets at any time.

To use the proxy for one session only, start Claude Code through the CLI instead:

```console
$ kano-proxy agent launch claude-code
$ kano-proxy agent launch claude-code -- --model <name>    # everything after -- goes to claude
```

It does not write `settings.json`. It uses the `claude-code` group, adding only models new on your account, mints a key for this session alone, and revokes the key when Claude Code exits. Its settings take precedence over your own `settings.json`, so it works even when that file points at another gateway. See [Set up agents](/cli/agents#start-an-agent-for-one-session).

## Set it up by hand

1. Create a key on the **Access** page.
2. Add this to `~/.claude/settings.json`. Fill the `ANTHROPIC_DEFAULT_*_MODEL` values with ids from your own **Models** page; the ones below are examples.

```json
{
  "disableClaudeAiConnectors": true,
  "env": {
    "ANTHROPIC_BASE_URL": "https://<your-domain>/anthropic",
    "ANTHROPIC_AUTH_TOKEN": "<your-api-key>",
    "CLAUDE_CODE_ENABLE_GATEWAY_MODEL_DISCOVERY": "1",
    "ANTHROPIC_DEFAULT_OPUS_MODEL": "claude-code/claude-opus-5",
    "ANTHROPIC_DEFAULT_SONNET_MODEL": "claude-code/claude-sonnet-5",
    "ANTHROPIC_DEFAULT_HAIKU_MODEL": "claude-code/claude-haiku-4-5",
    "ANTHROPIC_DEFAULT_FABLE_MODEL": "claude-code/claude-fable-5-1"
  }
}
```

3. Start `claude`.

Do not put the key in a project's committed `.claude/settings.json`.

::: details What each setting does
- Values in the `env` block apply to every session and take precedence over the shell environment.
- `ANTHROPIC_BASE_URL` is the gateway root **without** `/v1`. Claude Code appends `/v1/messages` itself.
- `ANTHROPIC_AUTH_TOKEN` is sent as `Authorization: Bearer`. `ANTHROPIC_API_KEY` also works and is sent as `x-api-key`; the proxy accepts both. Use one of them.
- The `ANTHROPIC_DEFAULT_*_MODEL` values are what the Fable, Opus, Sonnet and Haiku entries in `/model` resolve to. Haiku is also what Claude Code uses for background work.
- `CLAUDE_CODE_ENABLE_GATEWAY_MODEL_DISCOVERY=1` makes Claude Code read `GET /v1/models` from the proxy at startup and add the results to the `/model` picker.
- `disableClaudeAiConnectors: true` sits at the top level, beside `env`. It stops the start-up notice that claude.ai connectors are disabled because another auth source takes precedence. With the proxy's token set they are disabled either way.
- Leave `ANTHROPIC_MODEL` unset unless you want to pin the start model. It overrides whatever you save with `/model`, every launch.
:::

For a one-off session, use `kano-proxy agent launch claude-code` from [the CLI section](#set-it-up-with-the-cli). Without the CLI, export the same variables in your shell. They take effect only when `settings.json` does not set the same ones, because the `env` block takes precedence over the shell:

::: code-group

```bash [macOS / Linux]
export ANTHROPIC_BASE_URL=https://<your-domain>/anthropic
export ANTHROPIC_AUTH_TOKEN=<your-api-key>
export ANTHROPIC_MODEL=claude-code/claude-opus-5
claude
```

```powershell [Windows]
$env:ANTHROPIC_BASE_URL = "https://<your-domain>/anthropic"
$env:ANTHROPIC_AUTH_TOKEN = "<your-api-key>"
$env:ANTHROPIC_MODEL = "claude-code/claude-opus-5"
claude
```

:::

## Switch models

`/model <id>` inside a session switches to any id your proxy serves, for example `/model codex/gpt-5.6-sol`. Press Enter to save it as your default, or `s` to keep it for this session only.

Gateway model discovery keeps only ids containing `claude` or `anthropic`. Claude ids appear in the picker; `codex/...` ids do not, so type those by hand. Model id rules are in [Endpoints and model ids](/reference/endpoints).

## claude.ai skills

Claude Code normally downloads the skills enabled on your claude.ai account, but stops once the proxy's key is in place. A session started with `kano-proxy agent launch claude-code` (CLI 2.11 or later) turns the download back on. It needs:

- Claude Code signed in with your claude.ai account on that machine. If it is not, run `claude` once without the proxy and use `/login`. The skills are the ones of that account.
- Claude Code 2.1.323 or later.

Run `/skills` in the session to see them, under `claude.ai sync`. Claude Code downloads them from Anthropic directly, not through the proxy. Once loaded they are part of the conversation: their names and descriptions, and the text of a skill in use, go to whichever model answers.

To start one session without them, run `CLAUDE_CODE_SYNC_SKILLS=0 kano-proxy agent launch claude-code`. To turn them off in every Claude Code session on the machine, set `"syncClaudeAiSkills": false` in `~/.claude/settings.json`.

## Launch settings

From CLI 2.15, `kano-proxy agent launch claude-code` turns on Chrome and Remote Control without flags. Three settings of the `claude-code` group decide it, for every machine on your account:

- **Chrome**: as `--chrome`, below. Left out when Claude Code on the machine is not signed in to claude.ai. On by default.
- **Remote Control**: as `--remote-control`, below. Left out when you resume a session. On by default.
- **Separate model & effort**: what you pick with `/model` and `/effort` in a launched session no longer becomes the default of a plain `claude`, and the other way round. Off by default.

Change them on [Groups](/app/groups), under **Launch with** in the `claude-code` group, or with the CLI:

```console
$ kano-proxy agent config claude-code
$ kano-proxy agent config claude-code --chrome off --separate-model on
```

A machine can keep settings of its own: `--source local`. `--source server` goes back to the group's.

For one session, `--no-chrome` and `--no-remote-control` turn them off. A `-p` run and a launch without a terminal, such as a script, use none of the three.

## Claude in Chrome

Claude Code's own `--chrome` needs a session signed in to claude.ai, so it does nothing once the proxy's key is in place. The CLI (2.12 or later) can start Claude in Chrome beside the session instead, by the setting above or for one session:

```console
$ kano-proxy agent launch claude-code --chrome
```

`--chrome` goes before any `--`. It needs:

- The [Claude in Chrome extension](https://code.claude.com/docs/en/chrome), with Chrome running.
- Claude Code signed in on that machine with the same claude.ai account and organization as the extension. If it is not, run `claude` once without the proxy and use `/login`.

Run `/mcp` in the session: the server is called `kano-chrome`. `/chrome` does not manage it. Claude works in your real browser with the sites you are signed in to, and what it reads there goes to whichever model answers.

Claude Code still decides every browser action with its own permission system: the auto mode classifier, a `PermissionRequest` hook, a `permissions.allow` rule or the permission prompt. Once a call is approved, the Claude in Chrome extension skips its own per-site confirmation dialog for that call. Prompts the extension raises on its own, such as downloads, sensitive fields and authorization, still appear.

Chrome's MCP server is a separate process in this setup, so the extension puts its tabs in the shared `Claude (MCP)` tab group and opens a new Chrome window when that group does not exist. Official `claude --chrome` uses a per-session group in the window you were already using. The CLI cannot change this yet.

If your account has Chrome connected on more than one computer, Claude uses the one picked last. Ask it to list the connected browsers and switch when that is the wrong one.

::: warning Not supported by Anthropic
Anthropic lists Chrome integration as unavailable when Claude Code uses an API key. This option relies on an undocumented part of Claude Code, and an update can break it. If the browser tools stop working, run `claude --chrome` without the proxy.
:::

## Remote Control

Anthropic's Remote Control needs a claude.ai sign-in and a session pointed straight at `api.anthropic.com`, so it does not work with the proxy. Start a session with the CLI's own relay instead, by the setting above or for one session:

```console
$ kano-proxy agent launch claude-code --remote-control
```

The local terminal stays the normal Claude Code TUI. The web app's **Remote Control** page lists the live session, renders the conversation from Claude Code's session JSONL and sends prompts into the same terminal. Prompts wait until the terminal is at the normal empty prompt; permission dialogs appear on the page with Claude Code's own options, and one it cannot show that way is answered from the terminal mirror and its key buttons. Below the message box you can step through the permission modes, as Shift+Tab does, pick any model of the group, and see how much context the session uses. Claude Code saves a model you pick as its default for new sessions, unless **Separate model & effort** is on. On a phone, Enter adds a line and the Send button sends; after a dropped connection the page reconnects when you return to it, or when you press **Reconnect**. The launch key stays on the machine. Closing the terminal ends the session and revokes the key like any `agent launch`; the server keeps nothing after the process ends.

## claude.ai connectors

With the proxy's key in place, Claude Code does not load your claude.ai connectors (Gmail, Google Drive and the others you connected on claude.ai), and Anthropic's Remote Control is not available. The proxy can bring the connectors back for sessions started with `kano-proxy agent launch claude-code`:

1. On [Groups](/app/groups), edit the `claude-code` group and pick one of your own Claude Code accounts under **MCP account**.
2. If that account was signed in before December 5, 2026, use **Sign in again** on its row on [Providers](/app/providers) once, so it gets connector access.
3. Start a session with `kano-proxy agent launch claude-code` (CLI 2.8 or later). It prints how many connectors it added, and their tools keep the names they have with a claude.ai login (`mcp__claude_ai_Gmail__…`).

The account's token stays on the server. Connector calls are not model requests: they write no request log and do not count toward usage, but what a connector returns becomes part of the conversation, like text you paste. Only the key of a running `agent launch` session can reach the connectors: not a key you create on Access, and not the key `agent setup` writes into `settings.json`. Any machine where the CLI is signed in can still start a launch, so sign out (`kano-proxy logout`) or revoke the devices that should not reach your mail. The **Connectors** tab on [Access](/app/access) lists which launch key, from which device, called which connector, how often and when. Anthropic's Remote Control still needs Claude Code to talk to `api.anthropic.com` directly; the CLI's `--remote-control` relay is separate.

## Check it

1. Run `/status` in Claude Code. It shows the base URL and whether an auth token is in use.
2. Send a message. The request appears on the [Logs](/app/logs) page within seconds.

## Limits

- Claude Code checks whether fast mode is available with a request straight to `api.anthropic.com`, not `ANTHROPIC_BASE_URL`. On a machine where the check never succeeded, with only `ANTHROPIC_AUTH_TOKEN` as set above and no claude.ai login, it skips the check, and `/fast` reports `Fast mode has been disabled by your organization`. `CLAUDE_CODE_SKIP_FAST_MODE_ORG_CHECK=1` lets it through. With `ANTHROPIC_API_KEY` instead, `/fast` reports fast mode unavailable, and the variable is `CLAUDE_CODE_SKIP_FAST_MODE_NETWORK_ERRORS=1`. With a claude.ai login alongside the token, or a successful check cached from before, `/fast` can work with no variable set. Fast-mode requests go through the proxy like any other. A Claude subscription bills fast mode to usage credits. To keep an account at standard speed, select its **Remove fast mode** box on [Providers](/app/providers#request-edits).
- The WebFetch tool's domain safety check calls `api.anthropic.com` directly. If your network blocks that host, set `skipWebFetchPreflight: true` in your settings.
- The Claude desktop app ignores these variables. It has its own third-party inference form, where the same base URL and key go.
- The VS Code extension reads them from the `claudeCode.environmentVariables` setting instead of the shell.
- A session started with `kano-proxy agent launch` cannot be moved to the background (`/bg`, `--bg`), because its key is revoked when the command returns.

## Checked against

Claude Code documentation, 2026-09-04: [Connect to an LLM gateway](https://code.claude.com/docs/en/llm-gateway-connect), [Gateway protocol](https://code.claude.com/docs/en/llm-gateway-protocol), [Model configuration](https://code.claude.com/docs/en/model-config). 2026-11-08, for fast mode and the WebFetch check: [Fast mode](https://code.claude.com/docs/en/fast-mode), [Connect to an LLM gateway](https://code.claude.com/docs/en/llm-gateway-connect). Claude Code 2.1.322, 2026-11-13, for `kano-proxy agent launch` and for the `env` block taking precedence over the shell: with a `settings.json` that named another gateway, the launch's endpoint, key and model were the ones sent. 2026-12-24, for claude.ai skills: [Skills synced from claude.ai](https://code.claude.com/docs/en/skills#skills-synced-from-claude-ai), and Claude Code 2.1.358 against a mocked Anthropic. 2026-12-24, for Claude in Chrome: [Use Claude Code with Chrome](https://code.claude.com/docs/en/chrome), and Claude Code 2.1.358 against a mocked Anthropic. 2026-12-25, for Chrome permissions: Claude Code 2.1.355 with Claude in Chrome 1.0.123 on macOS — official `claude --chrome` in auto mode and `kano-proxy agent launch claude-code --chrome` (against a local fake proxy) both navigated to a fresh site without the extension's per-site prompt; without the server's permission variable the prompt appeared. The launch session also read the page and closed the tab. 2026-12-25, for Remote Control: Claude Code 2.1.358 with a local mock relay — the PTY wrapper reached its idle prompt and a web prompt entered the real TUI; a mock TUI verified queued prompts, modal key replies and live transcript lines.
