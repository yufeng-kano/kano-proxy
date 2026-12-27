# Remote Control — drive a launched session from the web

`kano-proxy agent launch claude-code --remote-control` starts Claude Code normally in the
local terminal and also makes it reachable from the signed-in web app's **Remote Control**
page. The local terminal stays the primary surface: both sides read the same session, and
both can send input. It is not Anthropic's Remote Control feature (which requires
`api.anthropic.com` and a claude.ai subscription): model requests still go through the proxy
with the launch's key, and nothing is stored by the server beyond the live process.

## CLI

- **Switch:** `--remote-control` on `agent launch claude-code` only, or the group's launch setting, on by default since CLI 2.15 ([cli.md](./cli.md) § Command surface, `agent config`); `--no-remote-control` turns it off for one run. Codex is refused. A dry run
  shows the planned relay session without connecting.
- **PTY:** Claude Code runs under a pseudo-terminal the CLI owns. The local terminal receives
  the same raw bytes as before (raw mode, shortcuts, paste, resize, slash commands, permission
  dialogs), while the CLI also mirrors the screen and forwards queued web input. Closing the
  terminal ends the launch and revokes the key as before; there is no detached daemon.
  Ctrl-Z suspends the launch as a whole: Claude Code puts the terminal back but has no shell
  behind its PTY, so the CLI stops its own process group and wakes Claude Code on `fg`.
- **Transcript:** the CLI tails Claude Code's session JSONL under
  `$CLAUDE_CONFIG_DIR/projects` (or `~/.claude/projects`) and sends new raw lines of the types
  the web page reads: `user`, `assistant`, `system`, `permission-mode` and `mode`. The rest
  (request bodies, file snapshots) stays on the machine: it is large enough to push the
  conversation out of the bounded transcript. The server does not parse or persist the lines.
- **Prompt input:** a web prompt is queued until the screen parser sees the normal empty
  prompt and no local input in progress, then sent as a bracketed paste followed by Enter.
  Claude Code's predicted-prompt suggestion in the prompt box (the cursor sits on its first
  character) counts as empty. While a permission dialog or other modal is open it stays queued.
- **Keys:** `up`, `down`, `enter`, `escape`, `y`, `n`, `space`, `ctrl-c` and `shift-tab`
  (`\x1b[Z`). The CLI drops `shift-tab` while a dialog is open, because there it can approve the
  request or leave auto mode.
- **Models:** the names of the launch's model group go into the `hello` frame as
  `models: [{name, context_window?}]`. `context_window` is `max_input_tokens` from Claude Code's
  own catalog cache (`<config dir>/cache/model-catalog/*.json`), the smallest over the name's
  targets. It is left out when any target is not in that cache, or there is no cache.
- **Permission mode:** read from the footer on screen (`⏵⏵ auto mode on`). The session file
  records the mode only when a turn starts, so it cannot show the result of Shift+Tab.
- **No key to the browser:** the launch key stays in the CLI's settings file and local state.
  The relay carries terminal text and transcript lines, never the key.

### Dialogs

The CLI reads the dialog at the foot of the screen into `{id, title, body, question, options:
[{label, detail?}], selected, input, cancel, clipped}`. Every word comes from the screen; a label
or description that wrapped is joined again. It covers any single-choice list with Claude Code's
`❯` marker: permission requests, folder trust, `/model` confirmation, one-choice questions.

- **Not offered as rows:** checkbox lists, lists scrolled past the screen, sliders, and a list with
  a row the parser does not understand. `dialog` is then null, and the terminal mirror with its
  keys answers.
- **`id`** changes whenever the dialog does. The browser sends `{t: "answer", dialog, option}`
  with a 0-based option; the CLI ignores an id that is not the dialog on screen.
- **Answering:** the CLI sends one arrow key at a time and waits for the marker to move. It
  presses Enter only once the screen shows the marker on the chosen option, and once only. A
  changed dialog, a key from either side, or 10 seconds without arriving drops the answer.
- **Text options** (`input`): the marker moves there, but no Enter follows. The text is typed on
  the host.
- **`clipped`:** the dialog's top is off the screen, so its title and body are missing. The page
  says so.

## Server

In-memory registry in the core process, beside the tunnel registry; no schema, no database
row and no persisted transcript. A session disappears when its CLI socket closes or the
server restarts (the CLI reconnects and re-registers with a fresh snapshot).

| Route | Auth | Purpose |
|---|---|---|
| `GET /cli/v1/remote-control/connect/{sessionId}` | CLI device Bearer | WebSocket from the launch. The CLI sends a `hello` snapshot, then `line`, `terminal` and `status` updates (`status` carries `queued`, `permission_mode` and `dialog`); the server sends `prompt`, `key` and `answer` commands. One socket per session; a second replaces the first. |
| `GET /api/remote-control/sessions` | Session cookie | The caller's live sessions: `{sessions: [{id, title, cwd, started_at, updated_at, status, queued, permission_mode, models}]}`. |
| `GET /api/remote-control/sessions/{id}/stream` | Session cookie + `APP_URL` Origin | WebSocket to the browser. First frame is a `snapshot` (session, `dialog`, transcript, terminal); then `line`, `terminal`, `status` and `offline` events. Browser sends `prompt`, `key` and `answer`. |

The browser WebSocket upgrades only from the app's own origin. Session ids are UUIDs and
lookups are scoped to the signed-in user. Bounds: one CLI socket per session, 8 browser
viewers, 4 MiB / 2000 transcript lines kept in memory, 64 KiB terminal screen, 32 KiB prompt,
32 KiB dialog, 100 model names and 64-character status and mode. Model entries keep only their
name and limit. An older CLI sends no models, mode or dialog, and those controls stay empty. Oversized frames are dropped or truncate the old transcript, never grow
unbounded. Nothing content-shaped is logged at either end.

## Web UI

A top-level **Remote Control** destination (`/remote-control`) follows Claude Desktop's
conversation layout in the app's own colors: a searchable list of the caller's live sessions at the left, the selected
conversation in a centered column, and a composer docked under it. The bar above the
conversation holds the title, the working directory and the Terminal button. Below 860px the
list and the conversation take turns in one column (§ On a phone).

- **Transcript:** answers are plain Markdown prose, user messages a soft tinted block, and each
  run of thinking, tool calls and results folds into one line ("Ran 2 commands") that expands
  to every step's input and output. An interrupted request is a divider.
- **Composer:** Enter sends, Shift+Enter adds a line; it is disabled while the socket is down.
  While an on-screen keyboard is up, which has no Shift+Enter, Enter adds a line and only the Send
  button sends; a hardware keyboard on the same device keeps Enter to send.
  An Interrupt button (`Ctrl-C`) shows while Claude Code works.
- **Dialog card:** an open dialog shows above the composer with its options as rows. A click, or
  the option's number while the focus is in the card, answers it. The rows lock until the relay
  reports a change.
- **Line beneath the composer:** session status, permission mode, queued prompts, model, context.
- **Permission mode:** a button that sends `shift-tab`, so it steps through the modes Claude Code
  offers in that session, in its order. It shows the footer's mode, else the newest one in the
  session file, and is off while a dialog is open.
- **Model:** a picker over the group's names. A choice is sent as the prompt `/model <name>`, with
  the same queue and guards; Claude Code may ask to confirm, which is a dialog like any other. The
  name shown is `message.model` of the newest answer, or a later `/model` that Claude Code
  confirmed. Claude Code also saves the choice in the user's own settings as the default for new
  sessions, and the picker says so.
- **Terminal:** the mirrored screen and its key buttons sit in a panel above the composer,
  closed by default. A dialog that cannot be shown as rows opens it, and it closes again with the
  dialog unless the user opened it.

### On a phone

Below 860px an open conversation is the whole screen, as in the Claude app:

- **One bar:** the shell's own bar is hidden while a conversation is open, and the conversation's
  bar is back, title and Terminal. Back, the button or the
  phone's gesture, leads to the list, where the shell's bar and menu are
  ([admin-ui.md](./admin-ui.md) § Back).
- **One status row:** status glyph, mode, queued prompts, model, context. The status word shows only
  where nothing else on screen says it (waiting, starting, local input in progress, or a request
  whose terminal the user closed).
- **An answer replaces the composer:** while a dialog card, or the terminal opened for one, is up,
  the composer and the status row are hidden, because a prompt could only queue behind it. The
  draft is kept.
- **On-screen keyboard:** it covers the page instead of resizing it, so the page follows
  `visualViewport` while the keyboard is up: the bar stays at the top, the composer sits on the
  keyboard, and the status row is hidden.

### Context usage

The gauge at the right of the line opens a panel. All counts are `message.usage` fields of the
session file; subagent entries are skipped.

- **Context used** is `input_tokens + cache_read_input_tokens + cache_creation_input_tokens` of the
  newest answer. A percentage and free space appear only when the model has a `context_window`;
  otherwise the count stands alone. Claude Code may compact before that limit, at its own
  auto-compact window, which the page does not know.
- **Session total** adds up each answer once by message id, however many lines repeat it. When
  earlier lines fell out of the relay, the heading says the total covers the kept messages.
- **Compact** sends the prompt `/compact`. From a `compact_boundary` entry until the next answer the
  context size is unknown and shown as such; the panel states that entry's before and after counts.
- Claude Code's `/context` categories (system prompt, tools, memory files) are not in the session
  file, so the panel does not show them.

When the socket drops the page marks the session offline and retries six times. **Reconnect** in
the offline line starts over, and so does coming back to the tab, because a phone closes the socket
of a page in the background. A reconnect keeps the reader's place unless it was at the end. Refresh
also drops a session that is gone.

Chrome extension dialogs raised on the host machine's Chrome do not appear in the web page;
Claude Code's own terminal permission dialogs do.
