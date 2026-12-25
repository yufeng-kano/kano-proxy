//! Remote Control PTY runner and relay client (docs/remote-control.md).
//!
//! Claude Code runs under a pseudo-terminal owned by the launch: the local terminal
//! still receives every byte in raw mode, while the same session is mirrored to the
//! server and accepts queued prompts and key presses from the web page.

use std::collections::{HashMap, VecDeque};
use std::ffi::OsString;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use anyhow::{Context, Result};
use futures_util::{SinkExt, StreamExt};
use portable_pty::{native_pty_system, CommandBuilder, PtySize};
use serde::Serialize;
use serde_json::json;
use tokio::sync::mpsc;
use tokio_tungstenite::tungstenite::client::IntoClientRequest;
use tokio_tungstenite::tungstenite::Message as WsMessage;

use crate::agents::launch::signals::{Got, Signals};
use crate::agents::launch::Exit;
use crate::api::{self, Group};
use crate::state::StateFile;

const MAX_TRANSCRIPT_LINES: usize = 2000;
const MAX_TRANSCRIPT_BYTES: usize = 4 * 1024 * 1024;
const MAX_LINE_BYTES: usize = 1024 * 1024;
const MAX_TERMINAL_BYTES: usize = 64 * 1024;
const MAX_QUEUED_PROMPTS: usize = 20;
/// The only session entries the web page reads. The rest (request bodies, file snapshots) is
/// large enough to push the conversation out of the bounded transcript, so it stays local.
const RELAYED_ENTRIES: [&str; 5] = ["user", "assistant", "system", "permission-mode", "mode"];
const MAX_DIALOG_OPTIONS: usize = 20;
/// How long an arrow key may take to move the marker before it is sent again.
const ANSWER_STEP: Duration = Duration::from_millis(500);
/// An answer that has not reached its option by then is dropped, never confirmed.
const ANSWER_TIMEOUT: Duration = Duration::from_secs(10);
/// A dialog still on screen this long after its Enter is offered again.
const ANSWER_SETTLE: Duration = Duration::from_millis(1500);

struct RawGuard;
impl Drop for RawGuard {
    fn drop(&mut self) {
        let _ = crossterm::terminal::disable_raw_mode();
    }
}

/// How long Claude Code gets to give the terminal back after Ctrl-Z.
#[cfg(unix)]
const SUSPEND_DELAY: Duration = Duration::from_millis(300);

/// Ctrl-Z: Claude Code puts the terminal back and waits for `fg`, but its own PTY has no shell
/// to return to. The launch stops in its place, and wakes it when the shell continues the job.
#[cfg(unix)]
fn suspend(child: Option<u32>) {
    let _ = crossterm::terminal::disable_raw_mode();
    // SAFETY: plain signals; 0 is this process's own group, as the terminal's Ctrl-Z would
    // reach it, and Claude Code leads a session and group of its own.
    unsafe {
        libc::kill(0, libc::SIGTSTP);
    }
    // Another thread may take the signal a moment after `kill` returns: stop here, not later.
    std::thread::sleep(Duration::from_millis(50));
    let _ = crossterm::terminal::enable_raw_mode();
    if let Some(pid) = child {
        unsafe {
            libc::kill(-(pid as i32), libc::SIGCONT);
        }
    }
}

fn now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

fn new_session_id(seed: &str) -> String {
    use sha2::{Digest, Sha256};
    let mut hasher = Sha256::new();
    hasher.update(seed.as_bytes());
    hasher.update(std::process::id().to_le_bytes());
    hasher.update(
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos()
            .to_le_bytes(),
    );
    let digest = hasher.finalize();
    let mut b = [0u8; 16];
    b.copy_from_slice(&digest[..16]);
    b[6] = (b[6] & 0x0f) | 0x40;
    b[8] = (b[8] & 0x3f) | 0x80;
    format!(
        "{:02x}{:02x}{:02x}{:02x}-{:02x}{:02x}-{:02x}{:02x}-{:02x}{:02x}-{:02x}{:02x}{:02x}{:02x}{:02x}{:02x}",
        b[0], b[1], b[2], b[3], b[4], b[5], b[6], b[7], b[8], b[9], b[10], b[11], b[12], b[13], b[14], b[15]
    )
}

/// A fresh UUID-shaped id for one `--remote-control` launch. Not cryptographic.
pub fn remote_session_id(seed: &str) -> String {
    new_session_id(&format!("remote:{seed}"))
}

/// Claude Code validates `--session-id` as a UUID; the same generator is enough.
pub fn claude_session_id(seed: &str) -> String {
    new_session_id(&format!("claude:{seed}"))
}

/// One name the launch's model group serves, as the web page's model picker lists it.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct SessionModel {
    pub name: String,
    /// The context limit Claude Code's own catalog states; absent when it states none.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub context_window: Option<u64>,
}

/// The group's names in order. A limit is stated only when every target of the name is a
/// model in Claude Code's catalog cache, and is then the smallest of theirs: an unknown
/// target could answer with any window.
pub fn session_models(group: &Group) -> Vec<SessionModel> {
    let windows = claude_config_dir()
        .map(|dir| catalog_windows(&dir.join("cache").join("model-catalog")))
        .unwrap_or_default();
    models_with_windows(group, &windows)
}

fn models_with_windows(group: &Group, windows: &HashMap<String, u64>) -> Vec<SessionModel> {
    group
        .models
        .iter()
        .map(|model| {
            let limits: Option<Vec<u64>> = model
                .targets
                .iter()
                .map(|target| {
                    let id = target.model.split_once('/').map_or(target.model.as_str(), |(_, id)| id);
                    windows.get(id).copied()
                })
                .collect();
            SessionModel {
                name: model.name.clone(),
                context_window: limits.and_then(|all| all.into_iter().min()),
            }
        })
        .collect()
}

/// `max_input_tokens` by model id from Claude Code's cached catalogs; the newest file wins.
fn catalog_windows(dir: &Path) -> HashMap<String, u64> {
    fn collect(value: &serde_json::Value, out: &mut HashMap<String, u64>) {
        match value {
            serde_json::Value::Object(map) => {
                let id = map.get("id").and_then(serde_json::Value::as_str);
                let limit = value.pointer("/runtime/max_input_tokens").and_then(serde_json::Value::as_u64);
                if let (Some(id), Some(limit)) = (id, limit.filter(|n| *n > 0)) {
                    out.insert(id.to_string(), limit);
                }
                map.values().for_each(|child| collect(child, out));
            }
            serde_json::Value::Array(items) => items.iter().for_each(|child| collect(child, out)),
            _ => {}
        }
    }
    let mut files: Vec<(SystemTime, PathBuf)> = std::fs::read_dir(dir)
        .into_iter()
        .flatten()
        .flatten()
        .filter(|entry| entry.path().extension().is_some_and(|ext| ext == "json"))
        .filter_map(|entry| Some((entry.metadata().ok()?.modified().ok()?, entry.path())))
        .collect();
    files.sort();
    let mut windows = HashMap::new();
    for (_, path) in files {
        if let Some(value) = std::fs::read(&path).ok().and_then(|bytes| serde_json::from_slice(&bytes).ok()) {
            collect(&value, &mut windows);
        }
    }
    windows
}

fn is_relayed(line: &str) -> bool {
    #[derive(serde::Deserialize)]
    struct Entry<'a> {
        #[serde(rename = "type", borrow)]
        kind: std::borrow::Cow<'a, str>,
    }
    serde_json::from_str::<Entry>(line).is_ok_and(|entry| RELAYED_ENTRIES.contains(&entry.kind.as_ref()))
}

/// What the screen says right now, sent as one `status` frame.
#[derive(Clone, Debug, Default, PartialEq, Serialize)]
struct Status {
    status: String,
    queued: u32,
    /// The mode named by Claude Code's footer; none until it has shown one.
    permission_mode: Option<String>,
    dialog: Option<OpenDialog>,
}

/// A dialog as the web page sees it: `id` changes whenever the dialog does, so an answer can
/// only reach the one it was given for.
#[derive(Clone, Debug, PartialEq, Serialize)]
struct OpenDialog {
    id: String,
    #[serde(flatten)]
    dialog: Dialog,
}

struct SharedInner {
    title: String,
    cwd: String,
    started_at: i64,
    status: Status,
    models: Vec<SessionModel>,
    transcript: Vec<String>,
    transcript_bytes: usize,
    truncated: bool,
    terminal: String,
    frames: mpsc::UnboundedSender<String>,
}

struct Shared {
    inner: Mutex<SharedInner>,
}

impl Shared {
    fn hello(&self, drain: &mut mpsc::UnboundedReceiver<String>) -> String {
        // Hold the same lock the event producers take, so no event can slip
        // between this snapshot and draining the queue.
        let inner = self.inner.lock().unwrap();
        while drain.try_recv().is_ok() {}
        json!({
            "t": "hello",
            "title": inner.title,
            "cwd": inner.cwd,
            "started_at": inner.started_at,
            "status": inner.status.status,
            "queued": inner.status.queued,
            "permission_mode": inner.status.permission_mode,
            "dialog": inner.status.dialog,
            "models": inner.models,
            "transcript": inner.transcript,
            "truncated": inner.truncated,
            "terminal": inner.terminal,
        })
        .to_string()
    }

    fn line(&self, line: String) {
        let mut inner = self.inner.lock().unwrap();
        if line.len() > MAX_LINE_BYTES {
            return;
        }
        inner.transcript_bytes += line.len() + 1;
        inner.transcript.push(line.clone());
        while inner.transcript.len() > MAX_TRANSCRIPT_LINES
            || inner.transcript_bytes > MAX_TRANSCRIPT_BYTES
        {
            if inner.transcript.is_empty() {
                break;
            }
            let removed = inner.transcript.remove(0);
            inner.transcript_bytes = inner.transcript_bytes.saturating_sub(removed.len() + 1);
            inner.truncated = true;
        }
        let _ = inner
            .frames
            .send(json!({"t": "line", "line": line}).to_string());
    }

    fn terminal(&self, text: String) {
        if text.len() > MAX_TERMINAL_BYTES {
            return;
        }
        let mut inner = self.inner.lock().unwrap();
        if inner.terminal == text {
            return;
        }
        inner.terminal = text.clone();
        let _ = inner
            .frames
            .send(json!({"t": "terminal", "text": text}).to_string());
    }

    fn status(&self, status: Status) {
        let mut inner = self.inner.lock().unwrap();
        if inner.status == status {
            return;
        }
        let mut frame = json!(status);
        frame["t"] = json!("status");
        inner.status = status;
        let _ = inner.frames.send(frame.to_string());
    }
}

enum RemoteCommand {
    Prompt(String),
    Key(String),
    /// Choose option `option` (0-based) of the dialog with this id.
    Answer { dialog: String, option: usize },
}

fn claude_config_dir() -> Option<PathBuf> {
    if let Some(dir) = std::env::var_os("CLAUDE_CONFIG_DIR") {
        return Some(PathBuf::from(dir));
    }
    std::env::var_os("HOME")
        .or_else(|| std::env::var_os("USERPROFILE"))
        .map(|home| PathBuf::from(home).join(".claude"))
}

fn find_transcript(config_dir: &Path, session_id: &str) -> Option<PathBuf> {
    let projects = config_dir.join("projects");
    let entries = std::fs::read_dir(&projects).ok()?;
    for entry in entries.flatten() {
        let candidate = entry.path().join(format!("{session_id}.jsonl"));
        if candidate.is_file() {
            return Some(candidate);
        }
        if entry.path().is_dir() {
            if let Ok(children) = std::fs::read_dir(entry.path()) {
                for child in children.flatten() {
                    let candidate = child.path().join(format!("{session_id}.jsonl"));
                    if candidate.is_file() {
                        return Some(candidate);
                    }
                }
            }
        }
    }
    None
}

fn watch_transcript(
    config_dir: PathBuf,
    session_id: String,
    stop: Arc<AtomicBool>,
    tx: mpsc::UnboundedSender<String>,
) {
    let mut file: Option<std::fs::File> = None;
    let mut pending: Vec<u8> = Vec::new();
    while !stop.load(Ordering::Relaxed) {
        if file.is_none() {
            if let Some(path) = find_transcript(&config_dir, &session_id) {
                match std::fs::File::open(&path) {
                    Ok(opened) => file = Some(opened),
                    Err(_) => {}
                }
            }
        }
        if let Some(open) = file.as_mut() {
            let mut chunk = [0u8; 64 * 1024];
            loop {
                match open.read(&mut chunk) {
                    Ok(0) => break,
                    Ok(n) => {
                        pending.extend_from_slice(&chunk[..n]);
                        while let Some(pos) = pending.iter().position(|b| *b == b'\n') {
                            let line = pending.drain(..=pos).collect::<Vec<u8>>();
                            let line =
                                String::from_utf8_lossy(&line[..line.len().saturating_sub(1)])
                                    .to_string();
                            if line.len() <= MAX_LINE_BYTES
                                && is_relayed(&line)
                                && tx.send(line).is_err()
                            {
                                return;
                            }
                        }
                        if pending.len() > MAX_LINE_BYTES {
                            pending.clear();
                        }
                    }
                    Err(_) => break,
                }
            }
        }
        std::thread::sleep(Duration::from_millis(200));
    }
}

async fn websocket_loop(
    shared: Arc<Shared>,
    mut frames: mpsc::UnboundedReceiver<String>,
    commands: mpsc::UnboundedSender<RemoteCommand>,
    state_path: PathBuf,
    base_url: String,
    session_id: String,
) {
    let mut backoff = Duration::from_secs(1);
    loop {
        let state_file = StateFile::new(state_path.clone());
        let token = match api::fresh_access_token(&state_file).await {
            Ok(token) => token,
            Err(_) => {
                tokio::time::sleep(backoff).await;
                backoff = (backoff * 2).min(Duration::from_secs(10));
                continue;
            }
        };
        let ws_base = base_url
            .replacen("https://", "wss://", 1)
            .replacen("http://", "ws://", 1);
        let url = format!(
            "{}/cli/v1/remote-control/connect/{}",
            ws_base.trim_end_matches('/'),
            session_id
        );
        let Ok(mut request) = url.clone().into_client_request() else {
            tokio::time::sleep(backoff).await;
            continue;
        };
        if let Ok(value) = format!("Bearer {token}").parse() {
            request.headers_mut().insert("authorization", value);
        }
        let Ok((stream, _)) = tokio_tungstenite::connect_async(request).await else {
            tokio::time::sleep(backoff).await;
            backoff = (backoff * 2).min(Duration::from_secs(10));
            continue;
        };
        backoff = Duration::from_secs(1);
        let (mut sink, mut source) = stream.split();
        let hello = shared.hello(&mut frames);
        if sink.send(WsMessage::Text(hello.into())).await.is_err() {
            tokio::time::sleep(backoff).await;
            continue;
        }
        loop {
            tokio::select! {
                frame = frames.recv() => {
                    let Some(frame) = frame else { return };
                    if sink.send(WsMessage::Text(frame.into())).await.is_err() {
                        break;
                    }
                }
                incoming = source.next() => {
                    match incoming {
                        Some(Ok(WsMessage::Text(text))) => {
                            if let Ok(frame) = serde_json::from_str::<serde_json::Value>(&text) {
                                match frame.get("t").and_then(serde_json::Value::as_str) {
                                    Some("prompt") => {
                                        if let Some(text) = frame.get("text").and_then(serde_json::Value::as_str) {
                                            let _ = commands.send(RemoteCommand::Prompt(text.to_string()));
                                        }
                                    }
                                    Some("key") => {
                                        if let Some(key) = frame.get("key").and_then(serde_json::Value::as_str) {
                                            let _ = commands.send(RemoteCommand::Key(key.to_string()));
                                        }
                                    }
                                    Some("answer") => {
                                        let dialog = frame.get("dialog").and_then(serde_json::Value::as_str);
                                        let option = frame.get("option").and_then(serde_json::Value::as_u64);
                                        if let (Some(dialog), Some(option)) = (dialog, option) {
                                            let _ = commands.send(RemoteCommand::Answer { dialog: dialog.to_string(), option: option as usize });
                                        }
                                    }
                                    _ => {}
                                }
                            }
                        }
                        Some(Ok(WsMessage::Ping(payload))) => {
                            let _ = sink.send(WsMessage::Pong(payload)).await;
                        }
                        Some(Ok(WsMessage::Close(_))) | None => break,
                        Some(Ok(_)) => {}
                        Some(Err(_)) => break,
                    }
                }
            }
        }
        tokio::time::sleep(backoff).await;
    }
}

fn screen_rows(screen: &vt100::Screen) -> Vec<String> {
    let width = screen.size().1;
    screen
        .rows(0, width)
        .map(|row| row.trim_end().to_string())
        .collect()
}

/// Text after the input prompt glyph on the cursor's row, and whether the cursor sits on its
/// first character. Claude Code's predicted-prompt suggestion is drawn in the box like that,
/// with the cursor at its start; typed text has the cursor at its end.
fn prompt_draft(screen: &vt100::Screen) -> Option<(String, bool)> {
    let rows = screen_rows(screen);
    let (row, col) = screen.cursor_position();
    let line = rows.get(row as usize)?;
    let glyph = line.find('❯').or_else(|| line.find('›'))?;
    let glyph_char = line[glyph..].chars().next()?;
    let after = &line[glyph + glyph_char.len_utf8()..];
    let lead = after.len() - after.trim_start().len();
    let text = after.trim();
    let width = |sample: &str| sample.chars().map(|c| if c as u32 >= 0x1100 { 2 } else { 1 }).sum::<usize>();
    let start_col = width(&line[..glyph]) + 1 + width(&after[..lead]);
    Some((text.to_string(), !text.is_empty() && col as usize == start_col))
}

/// Text after the input prompt glyph on the cursor's row, if the cursor is on one.
fn prompt_text(screen: &vt100::Screen) -> Option<String> {
    prompt_draft(screen).map(|(text, _)| text)
}

fn is_placeholder(text: &str) -> bool {
    text.is_empty()
        || text.starts_with("Try ")
        || text.starts_with("Type ")
        || text.contains("? for shortcuts")
}

/// The prompt box shows a placeholder, including Claude Code's predicted-prompt suggestion
/// (drawn as text with the cursor at its first character, not typed input).
fn prompt_accepts_input(screen: &vt100::Screen) -> bool {
    prompt_draft(screen).is_some_and(|(text, suggestion)| is_placeholder(&text) || suggestion)
}

/// A full-width line: the edge of the prompt box or of a dialog.
fn is_rule(row: &str, cols: usize) -> bool {
    let row = row.trim();
    row.chars().count() + 2 >= cols && row.chars().all(|c| matches!(c, '─' | '▔'))
}

/// The cursor sits in the prompt box, so no dialog is up whatever the conversation above says.
fn at_prompt_box(screen: &vt100::Screen) -> bool {
    let rows = screen_rows(screen);
    let row = screen.cursor_position().0 as usize;
    let cols = screen.size().1 as usize;
    rows.get(row).is_some_and(|line| line.starts_with(['❯', '›']))
        && row > 0
        && is_rule(&rows[row - 1], cols)
}

fn modal_open(screen: &vt100::Screen) -> bool {
    if at_prompt_box(screen) {
        return false;
    }
    let rows = screen_rows(screen);
    let lines: Vec<String> = rows
        .iter()
        .rev()
        .take(24)
        .map(|line| line.to_lowercase())
        .collect();
    let has = |needle: &str| lines.iter().any(|line| line.contains(needle));
    let numbered = (has("1. yes") || has("1. no"))
        && (has("2. no") || has("2. yes") || has("3. no") || has("esc to cancel"));
    numbered
        || has("needs your permission")
        || has("trust this folder")
        || has("esc to cancel")
        || (has("do you want to") && (has("yes") || has("allow") || has("no")))
}

#[derive(Clone, Debug, PartialEq, Serialize)]
struct DialogOption {
    label: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    detail: Option<String>,
}

/// A choice Claude Code is asking for, exactly as its screen words it.
#[derive(Clone, Debug, PartialEq, Serialize)]
struct Dialog {
    title: Option<String>,
    /// Lines between the title and the question: the command, the diff, the plan.
    body: Vec<String>,
    question: Option<String>,
    options: Vec<DialogOption>,
    /// Index of the option the marker is on.
    selected: usize,
    /// The marked option is a text field: Enter would submit it empty.
    input: bool,
    /// Its footer offers Esc.
    cancel: bool,
    /// Its top is off the screen, so `title` and `body` are not known.
    clipped: bool,
}

/// Reads the dialog at the foot of the screen. Anything that is not plainly one list with one
/// choice — a form with checkboxes, a scrolled list, a slider — is `None`, and stays with the
/// terminal mirror and its keys.
fn parse_dialog(screen: &vt100::Screen) -> Option<Dialog> {
    if at_prompt_box(screen) {
        return None;
    }
    let cols = screen.size().1 as usize;
    let rows = screen_rows(screen);
    let indent = |row: &str| row.chars().take_while(|c| *c == ' ').count();
    let width = |text: &str| text.chars().map(|c| if c as u32 >= 0x1100 { 2 } else { 1 }).sum::<usize>();
    let numbered = |text: &str| -> Option<(usize, String)> {
        let (number, label) = text.split_once(". ")?;
        Some((number.parse().ok()?, label.trim().to_string()))
    };

    let marked = rows.iter().rposition(|row| row.trim_start().starts_with(['❯', '›']))?;
    let glyph = indent(&rows[marked]);
    // The marked row with its marker blanked, so every option starts in one column.
    let mut list = rows.clone();
    list[marked] = list[marked].replacen(['❯', '›'], " ", 1);
    let column = indent(&list[marked]);
    let is_numbered = numbered(list[marked].trim()).is_some();

    let mut start = marked;
    while !(is_numbered && numbered(list[start].trim()).is_some_and(|(n, _)| n == 1) && indent(&list[start]) == column) {
        let Some(above) = start.checked_sub(1).filter(|i| !list[*i].trim().is_empty() && indent(&list[*i]) >= column) else {
            break;
        };
        start = above;
    }

    let mut options: Vec<DialogOption> = Vec::new();
    let mut selected = None;
    let mut end = start;
    let mut previous_width = 0;
    while let Some(row) = list.get(end).filter(|row| !row.trim().is_empty()) {
        let text = row.trim();
        // More options than fit: the numbers on screen are not the whole list.
        if text.starts_with(['↑', '↓']) {
            return None;
        }
        let label = match indent(row) {
            at if at == column && is_numbered => numbered(text).filter(|(n, _)| *n == options.len() + 1).map(|(_, label)| label),
            at if at == column => Some(text.to_string()),
            _ => None,
        };
        if let Some(label) = label {
            if ["[ ]", "[x]", "[✓]", "[✔]", "◯", "◉", "☐", "☒"].iter().any(|mark| label.starts_with(mark)) {
                return None;
            }
            options.push(DialogOption { label, detail: None });
        } else if let Some(option) = options.last_mut().filter(|_| indent(row) > column) {
            // A label that ran to the edge continues; a line that would have fitted is its
            // description.
            let word = text.split(' ').next().map_or(0, width);
            let wrapped = previous_width + 1 + word + 2 > cols;
            let target = if option.detail.is_none() && wrapped { &mut option.label } else { option.detail.get_or_insert_default() };
            if !target.is_empty() {
                target.push(' ');
            }
            target.push_str(text);
        } else {
            // Part of the list this does not understand: never offer the rest without it.
            return None;
        }
        if end == marked {
            selected = Some(options.len() - 1);
        }
        previous_width = width(row);
        end += 1;
    }
    let selected = selected?;
    if !(2..=MAX_DIALOG_OPTIONS).contains(&options.len()) {
        return None;
    }

    // Between the dialog's top edge and its options: title, content, and the question last.
    let top = rows[..start].iter().rposition(|row| is_rule(row, cols));
    let above = &rows[top.map_or(0, |i| i + 1)..start];
    let last = above.iter().rposition(|row| !row.trim().is_empty());
    // A closing paragraph that asks nothing ("Files here can run code…") is content.
    let last = last.filter(|last| above[*last].trim_end().ends_with(['?', ':', '？', '：']));
    let question_start = last.map(|last| above[..last].iter().rposition(|row| row.trim().is_empty()).map_or(0, |i| i + 1));
    let paragraph = |lines: &[String]| lines.iter().map(|line| line.trim()).collect::<Vec<_>>().join(" ");
    let question = question_start.zip(last).map(|(from, to)| paragraph(&above[from..=to]));
    let mut title = None;
    let mut body: Vec<String> = Vec::new();
    if top.is_some() {
        for row in &above[..question_start.unwrap_or(above.len())] {
            let text = row.trim();
            if title.is_none() {
                title = (!text.is_empty()).then(|| text.to_string());
            } else if !text.is_empty() && text.chars().all(|c| c == '╌') {
                continue;
            } else {
                body.push(row.clone());
            }
        }
        let margin = body.iter().filter(|line| !line.is_empty()).map(|line| indent(line)).min().unwrap_or(0);
        for line in &mut body {
            let text = line.get(margin..).unwrap_or("");
            *line = text.strip_prefix("│ ").unwrap_or(text).to_string();
        }
        while body.first().is_some_and(|line| line.trim().is_empty()) {
            body.remove(0);
        }
        while body.last().is_some_and(|line| line.trim().is_empty()) {
            body.pop();
        }
    }

    // A list alone could be anything on screen; the footer or a question makes it a dialog.
    let footer = rows[end..].join("\n").to_lowercase();
    if footer.contains("to cycle") || footer.contains("? for shortcuts") {
        return None;
    }
    let cancel = footer.contains("esc to cancel");
    if !cancel
        && !footer.contains("enter to confirm")
        && !footer.contains("enter to select")
        && !question.as_deref().is_some_and(|text| text.ends_with('?'))
    {
        return None;
    }
    let (cursor_row, cursor_col) = screen.cursor_position();
    Some(Dialog {
        title,
        body,
        question,
        options,
        selected,
        input: cursor_row as usize == marked && cursor_col as usize > glyph + 1,
        cancel,
        clipped: top.is_none(),
    })
}

/// The permission mode the footer names ("⏵⏵ auto mode on (shift+tab to cycle)"), as the id
/// Claude Code's session file uses. A name this build does not know is passed on as shown.
fn footer_mode(screen: &vt100::Screen) -> Option<String> {
    let rows = screen_rows(screen);
    rows.iter().rev().filter(|row| !row.trim().is_empty()).take(3).find_map(|row| {
        let text = row.trim().strip_prefix("⏵⏵").or_else(|| row.trim().strip_prefix('⏸'))?;
        let name = text.split_once(" on").map(|(name, _)| name.trim())?;
        Some(
            match name.to_lowercase().as_str() {
                "auto mode" => "auto",
                "plan mode" => "plan",
                "accept edits" => "acceptEdits",
                "bypass permissions" => "bypassPermissions",
                "manual mode" => "default",
                "don't ask" | "don’t ask" => "dontAsk",
                _ => return Some(name.chars().take(40).collect()),
            }
            .to_string(),
        )
    })
}

/// Follows the dialog on screen and walks the marker to the option the web page chose.
#[derive(Default)]
struct DialogTracker {
    sequence: u64,
    open: Option<OpenDialog>,
    answer: Option<Answer>,
    /// The dialog Enter was sent to, until it leaves the screen.
    confirmed: Option<(Dialog, Instant)>,
}

struct Answer {
    option: usize,
    deadline: Instant,
    /// Where the marker was when the last arrow was sent, and when.
    moved: Option<(usize, Instant)>,
}

impl DialogTracker {
    fn update(&mut self, dialog: Option<Dialog>, now: Instant) {
        let same = |a: &Dialog, b: &Dialog| (&a.title, &a.body, &a.question, &a.options) == (&b.title, &b.body, &b.question, &b.options);
        if let Some((confirmed, at)) = &self.confirmed {
            if dialog.as_ref().is_some_and(|d| same(d, confirmed)) && now.duration_since(*at) < ANSWER_SETTLE {
                self.open = None;
                return;
            }
            self.confirmed = None;
        }
        self.open = dialog.map(|dialog| {
            let id = match &self.open {
                Some(open) if same(&open.dialog, &dialog) => open.id.clone(),
                _ => {
                    self.sequence += 1;
                    self.answer = None;
                    self.sequence.to_string()
                }
            };
            OpenDialog { id, dialog }
        });
        if self.open.is_none() {
            self.answer = None;
        }
    }

    fn choose(&mut self, id: &str, option: usize, now: Instant) {
        if self.open.as_ref().is_some_and(|open| open.id == id && option < open.dialog.options.len()) {
            self.answer = Some(Answer { option, deadline: now + ANSWER_TIMEOUT, moved: None });
        }
    }

    /// The next key of a pending answer, if one is due. Enter only follows a screen that shows
    /// the marker on the chosen option.
    fn next_key(&mut self, now: Instant) -> Option<&'static str> {
        let dialog = &self.open.as_ref()?.dialog;
        let answer = self.answer.as_mut()?;
        if now >= answer.deadline {
            self.answer = None;
            return None;
        }
        if dialog.selected == answer.option {
            self.answer = None;
            if dialog.input {
                return None;
            }
            self.confirmed = Some((dialog.clone(), now));
            self.open = None;
            return Some("enter");
        }
        if answer.moved.is_some_and(|(from, at)| from == dialog.selected && now.duration_since(at) < ANSWER_STEP) {
            return None;
        }
        answer.moved = Some((dialog.selected, now));
        Some(if answer.option > dialog.selected { "down" } else { "up" })
    }
}

fn screen_busy(screen: &vt100::Screen) -> bool {
    let rows = screen_rows(screen);
    let tail = rows
        .iter()
        .filter(|row| !row.trim().is_empty())
        .rev()
        .take(8)
        .cloned()
        .collect::<Vec<_>>()
        .join("\n")
        .to_lowercase();
    tail.contains("esc to interrupt") || tail.contains("ctrl-c to interrupt")
}

fn dialog_open(screen: &vt100::Screen) -> bool {
    modal_open(screen) || parse_dialog(screen).is_some()
}

fn screen_status(
    screen: &vt100::Screen,
    local_dirty: bool,
    injection_pending: bool,
    queued: usize,
) -> &'static str {
    if dialog_open(screen) {
        "attention"
    } else if injection_pending || screen_busy(screen) {
        "working"
    } else if queued > 0 {
        if local_dirty {
            "local"
        } else {
            "waiting"
        }
    } else if !local_dirty && prompt_accepts_input(screen) {
        "ready"
    } else {
        "starting"
    }
}

fn can_inject(screen: &vt100::Screen, local_dirty: bool, injection_pending: bool) -> bool {
    !local_dirty
        && !injection_pending
        && !dialog_open(screen)
        && !screen_busy(screen)
        && prompt_accepts_input(screen)
}

fn key_bytes(key: &str) -> Option<&'static [u8]> {
    Some(match key {
        "shift-tab" => b"\x1b[Z",
        "up" => b"\x1b[A",
        "down" => b"\x1b[B",
        "enter" => b"\r",
        "escape" => b"\x1b",
        "y" => b"y",
        "n" => b"n",
        "space" => b" ",
        "ctrl-c" => b"\x03",
        _ => return None,
    })
}

/// Run Claude Code under a PTY and relay it. `argv` includes the program as argv[0].
pub async fn run_pty(
    state_path: &Path,
    base_url: &str,
    argv: Vec<OsString>,
    remote_id: &str,
    claude_session_id: &str,
    models: Vec<SessionModel>,
    signals: &mut Signals,
) -> Result<Exit> {
    let (cols, rows) = crossterm::terminal::size().unwrap_or((80, 24));
    let (mut cur_cols, mut cur_rows) = (cols, rows);
    crossterm::terminal::enable_raw_mode().context("cannot put the terminal in raw mode")?;
    let _raw = RawGuard;
    let pty = native_pty_system();
    let pair = pty
        .openpty(PtySize {
            rows,
            cols,
            pixel_width: 0,
            pixel_height: 0,
        })
        .context("cannot open a pty")?;
    let cwd = std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."));
    let mut cmd = CommandBuilder::from_argv(argv);
    cmd.cwd(&cwd);
    let mut child = pair
        .slave
        .spawn_command(cmd)
        .context("cannot start Claude Code under the pty")?;
    #[cfg(unix)]
    let child_pid = child.process_id();
    let mut killer = child.clone_killer();
    let mut reader = pair
        .master
        .try_clone_reader()
        .context("cannot read the pty")?;
    let writer = pair.master.take_writer().context("cannot write the pty")?;
    let writer = Arc::new(Mutex::new(writer));
    drop(pair.slave);

    let (pty_tx, mut pty_rx) = mpsc::unbounded_channel::<Vec<u8>>();
    std::thread::spawn(move || {
        let mut buf = [0u8; 8192];
        loop {
            match reader.read(&mut buf) {
                Ok(0) | Err(_) => break,
                Ok(n) => {
                    if pty_tx.send(buf[..n].to_vec()).is_err() {
                        break;
                    }
                }
            }
        }
    });

    let (stdin_tx, mut stdin_rx) = mpsc::unbounded_channel::<Vec<u8>>();
    std::thread::spawn(move || {
        let mut stdin = std::io::stdin();
        let mut buf = [0u8; 4096];
        loop {
            match stdin.read(&mut buf) {
                Ok(0) | Err(_) => break,
                Ok(n) => {
                    if stdin_tx.send(buf[..n].to_vec()).is_err() {
                        break;
                    }
                }
            }
        }
    });

    let (frames_tx, frames_rx) = mpsc::unbounded_channel::<String>();
    let title = {
        let base = cwd
            .file_name()
            .and_then(|s| s.to_str())
            .filter(|s| !s.is_empty())
            .unwrap_or("Claude Code");
        format!("Claude Code — {base}")
    };
    let shared = Arc::new(Shared {
        inner: Mutex::new(SharedInner {
            title: title.chars().take(200).collect(),
            cwd: cwd.display().to_string().chars().take(500).collect(),
            started_at: now_ms(),
            status: Status { status: "starting".to_string(), ..Status::default() },
            models,
            transcript: Vec::new(),
            transcript_bytes: 0,
            truncated: false,
            terminal: String::new(),
            frames: frames_tx,
        }),
    });
    let (commands_tx, mut commands_rx) = mpsc::unbounded_channel::<RemoteCommand>();
    let ws_state_path = state_path.to_path_buf();
    let ws_base_url = base_url.to_string();
    let ws_session_id = remote_id.to_string();
    let ws_shared = shared.clone();
    let ws_task = tokio::spawn(async move {
        websocket_loop(
            ws_shared,
            frames_rx,
            commands_tx,
            ws_state_path,
            ws_base_url,
            ws_session_id,
        )
        .await
    });

    let config_dir = claude_config_dir().unwrap_or_else(|| PathBuf::from(".claude"));
    let (lines_tx, mut lines_rx) = mpsc::unbounded_channel::<String>();
    let stop_watcher = Arc::new(AtomicBool::new(false));
    let watcher = {
        let stop = stop_watcher.clone();
        let id = claude_session_id.to_string();
        std::thread::spawn(move || watch_transcript(config_dir, id, stop, lines_tx))
    };

    let (exit_tx, mut exit_rx) = tokio::sync::oneshot::channel();
    tokio::task::spawn_blocking(move || {
        let _ = exit_tx.send(child.wait());
    });

    let mut parser = vt100::Parser::new(rows, cols, 0);
    let mut queued: VecDeque<String> = VecDeque::new();
    let mut local_dirty = false;
    let mut injection_pending = false;
    let mut injected_at: Option<Instant> = None;
    let mut injected_snippet = String::new();
    let mut last_terminal = String::new();
    let mut last_terminal_at = Instant::now() - Duration::from_secs(1);
    let mut dialogs = DialogTracker::default();
    let mut permission_mode: Option<String> = None;
    let mut stop_signal: Option<i32> = None;
    #[cfg(unix)]
    let mut suspend_at: Option<Instant> = None;
    let mut ticker = tokio::time::interval(Duration::from_millis(100));

    let result = loop {
        tokio::select! {
                    exit = &mut exit_rx => {
                        let exit = exit.ok().and_then(|r| r.ok());
                        break match (stop_signal, exit) {
                            (Some(signal), _) => Ok(Exit::Signal(signal)),
                            (None, Some(status)) => Ok(Exit::Code(status.exit_code() as i32)),
                            (None, None) => Ok(Exit::Code(1)),
                        };
                    }
                    got = signals.next() => {
                        if let Got::Stop(signal) = got {
                            stop_signal = Some(signal);
                            let _ = killer.kill();
                        }
                    }
                    raw = pty_rx.recv() => {
                        let Some(bytes) = raw else { continue };
                        let mut out = std::io::stdout().lock();
                        let _ = out.write_all(&bytes);
                        let _ = out.flush();
                        parser.process(&bytes);
                        if injection_pending {
                            if let Some(at) = injected_at {
                                if at.elapsed() >= Duration::from_millis(250) {
                                    if let Some(text) = prompt_text(parser.screen()) {
                                        if injected_snippet.is_empty() || !text.contains(&injected_snippet) {
                                            injection_pending = false;
                                            injected_at = None;
                                        }
                                    }
                                }
                            }
                        }
                    }
                    raw = stdin_rx.recv() => {
                        let Some(bytes) = raw else { continue };
                        // Someone at the terminal is answering: do not move the marker under them.
                        // Bare terminal replies also land here, and only cost a second press.
                        dialogs.answer = None;
                        // Ctrl-Z, plain or in the terminal's extended key encoding.
                        #[cfg(unix)]
                        if bytes == [0x1a] || bytes == b"\x1b[122;5u" {
                            suspend_at = Some(Instant::now() + SUSPEND_DELAY);
                        }
                        if let Ok(mut writer) = writer.lock() {
                            let _ = writer.write_all(&bytes);
                            let _ = writer.flush();
                        }
                        if bytes.iter().any(|b| matches!(*b, b'\r' | b'\n' | 0x03 | 0x04)) || bytes.as_slice() == b"\x1b" {
                            local_dirty = false;
                        } else if bytes.first() != Some(&0x1b) && !dialog_open(parser.screen()) {
                            // Terminal replies to Claude Code's own cursor/colour queries start
                            // with ESC; they are not the user typing, and counting them would
                            // keep every web prompt queued forever. A key that answers a dialog
                            // leaves nothing in the prompt box either.
                            local_dirty = true;
                        }
                    }
        raw = lines_rx.recv() => {
                        if let Some(line) = raw { shared.line(line); }
                    }
        raw = commands_rx.recv() => {
                        let Some(command) = raw else { continue };
                        match command {
                            RemoteCommand::Prompt(text) => {
                                if queued.len() < MAX_QUEUED_PROMPTS {
                                    queued.push_back(text);
                                }
                            }
                            RemoteCommand::Answer { dialog, option } => dialogs.choose(&dialog, option, Instant::now()),
                            // In a dialog Shift+Tab can approve the request or leave auto mode.
                            RemoteCommand::Key(key) if key == "shift-tab" && dialog_open(parser.screen()) => {}
                            RemoteCommand::Key(key) => {
                                dialogs.answer = None;
                                let answering = dialog_open(parser.screen());
                                if let Some(bytes) = key_bytes(&key) {
                                    if let Ok(mut writer) = writer.lock() {
                                        let _ = writer.write_all(bytes);
                                        let _ = writer.flush();
                                    }
                                    match key.as_str() {
                                        "y" | "n" | "space" if !answering => local_dirty = true,
                                        "enter" | "escape" | "ctrl-c" => {
                                            local_dirty = false;
                                            injection_pending = false;
                                        }
                                        _ => {}
                                    }
                                }
                            }
                        }
                    }
                    _ = ticker.tick() => {
                        #[cfg(unix)]
                        if suspend_at.is_some_and(|at| at <= Instant::now()) {
                            suspend_at = None;
                            suspend(child_pid);
                        }
                        if let Ok((new_cols, new_rows)) = crossterm::terminal::size() {
                            if new_cols != cur_cols || new_rows != cur_rows {
                                cur_cols = new_cols;
                                cur_rows = new_rows;
                                let _ = pair.master.resize(PtySize { rows: new_rows, cols: new_cols, pixel_width: 0, pixel_height: 0 });
                                parser.set_size(new_rows, new_cols);
                            }
                        }
                        let current = parser.screen().contents();
                        if current != last_terminal && last_terminal_at.elapsed() >= Duration::from_millis(100) {
                            last_terminal = current.clone();
                            last_terminal_at = Instant::now();
                            shared.terminal(current);
                        }
                        let screen = parser.screen();
                        if injection_pending {
                            if let Some(at) = injected_at {
                                if at.elapsed() >= Duration::from_millis(250) {
                                    if let Some(text) = prompt_text(screen) {
                                        if injected_snippet.is_empty() || !text.contains(&injected_snippet) {
                                            injection_pending = false;
                                            injected_at = None;
                                        }
                                    }
                                }
                            }
                        }
                        let now = Instant::now();
                        dialogs.update(parse_dialog(screen), now);
                        if let Some(bytes) = dialogs.next_key(now).and_then(key_bytes) {
                            if let Ok(mut writer) = writer.lock() {
                                let _ = writer.write_all(bytes);
                                let _ = writer.flush();
                            }
                        }
                        // Hidden while a dialog is up: the last one shown still holds.
                        permission_mode = footer_mode(screen).or(permission_mode);
                        if !injection_pending && can_inject(screen, local_dirty, injection_pending) {
                            if let Some(text) = queued.pop_front() {
                                let clean = text.replace('\u{1b}', "");
                                let mut payload = Vec::new();
                                payload.extend_from_slice(b"\x1b[200~");
                                payload.extend_from_slice(clean.as_bytes());
                                payload.extend_from_slice(b"\x1b[201~\r");
                                if let Ok(mut writer) = writer.lock() {
                                    if writer.write_all(&payload).and_then(|_| writer.flush()).is_ok() {
                                        injection_pending = true;
                                        injected_at = Some(Instant::now());
                                        injected_snippet = clean.chars().take(16).collect();
                                    }
                                }
                            }
                        }
                        shared.status(Status {
                            status: screen_status(screen, local_dirty, injection_pending, queued.len()).to_string(),
                            queued: queued.len() as u32,
                            permission_mode: permission_mode.clone(),
                            dialog: dialogs.open.clone(),
                        });
                    }
                }
    };

    while let Ok(bytes) = pty_rx.try_recv() {
        let mut out = std::io::stdout().lock();
        let _ = out.write_all(&bytes);
        let _ = out.flush();
    }
    stop_watcher.store(true, Ordering::Relaxed);
    ws_task.abort();
    let _ = watcher.join();
    drop(_raw);
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn generated_ids_are_uuid_shaped_and_distinct() {
        let a = remote_session_id("same");
        let b = claude_session_id("same");
        assert_eq!(a.len(), 36);
        assert_eq!(a.as_bytes()[14], b'4');
        assert_eq!(&a[8..9], "-");
        assert_ne!(a, b);
        assert!(a.chars().all(|c| c.is_ascii_hexdigit() || c == '-'));
    }

    #[test]
    fn prompt_and_modal_detection_follow_the_pty_screen() {
        let mut parser = vt100::Parser::new(24, 80, 0);
        parser.process(b"\x1b[2J\x1b[H\x1b[1;1H\xe2\x9d\xaf ");
        assert_eq!(prompt_text(parser.screen()).as_deref(), Some(""));
        assert!(can_inject(parser.screen(), false, false));

        parser.process(b"Try \"fix a bug\"");
        assert!(is_placeholder(&prompt_text(parser.screen()).unwrap()));
        assert!(!can_inject(parser.screen(), true, false));

        parser.process(b"\x1b[2J\x1b[HDo you want to proceed?\r\n\xe2\x9d\xaf 1. Yes\r\n  2. No");
        assert!(modal_open(parser.screen()));
        assert!(!can_inject(parser.screen(), false, false));

        let mut busy = vt100::Parser::new(24, 80, 0);
        busy.process(b"\x1b[2J\x1b[22;1Hesc to interrupt\r\n\x1b[24;1H\xe2\x9d\xaf ");
        assert!(screen_busy(busy.screen()));
        assert!(!can_inject(busy.screen(), false, false));
    }

    #[test]
    fn a_predicted_prompt_suggestion_is_not_typed_input() {
        let mut parser = screen(80, &[RULE, "❯ remote control 完成度如何", RULE, "  ⏵⏵ auto mode on (shift+tab to cycle)"]);
        // Claude Code draws the suggestion with the cursor on its first character.
        parser.process(b"\x1b[2;3H");
        assert_eq!(prompt_text(parser.screen()).as_deref(), Some("remote control 完成度如何"));
        assert!(can_inject(parser.screen(), false, false));
        assert_eq!(screen_status(parser.screen(), false, false, 0), "ready");
        // Typed text has the cursor at its end.
        parser.process(b"\x1b[2;28H");
        assert!(!prompt_accepts_input(parser.screen()));
        assert!(!can_inject(parser.screen(), false, false));
    }

    fn screen(cols: u16, rows: &[&str]) -> vt100::Parser {
        let mut parser = vt100::Parser::new(40, cols, 0);
        parser.process(rows.join("\r\n").as_bytes());
        parser
    }

    fn labels(dialog: &Dialog) -> Vec<&str> {
        dialog.options.iter().map(|option| option.label.as_str()).collect()
    }

    // Screens below follow Claude Code 2.1.358 against a stub upstream.
    const RULE: &str = "────────────────────────────────────────────────────────────";

    fn bash_dialog(selected: usize) -> vt100::Parser {
        let marker = |n: usize| if n == selected { "❯" } else { " " };
        let options = [
            format!(" {} 1. Yes", marker(0)),
            format!(" {} 2. Yes, and allow /private/etc access and touch /tmp/a.txt", marker(1)),
            "      commands".to_string(),
            format!(" {} 3. Yes, and switch to auto mode · auto mode handles", marker(2)),
            format!(" {} 4. No", marker(3)),
        ];
        let mut rows = vec!["❯ 1. an earlier message", "  2. that looks like a list", "", RULE, " Bash command", " Gather stats", "", "╌╌╌╌╌╌", " │ touch /tmp/a.txt &&", " │  wc -l", "╌╌╌╌╌╌", "", " Do you want to proceed?"];
        rows.extend(options.iter().map(String::as_str));
        rows.extend(["", " tab to amend · esc to cancel"]);
        screen(62, &rows)
    }

    #[test]
    fn a_permission_dialog_is_read_as_the_screen_words_it() {
        let dialog = parse_dialog(bash_dialog(1).screen()).unwrap();
        assert_eq!(dialog.title.as_deref(), Some("Bash command"));
        assert_eq!(dialog.body, ["Gather stats", "", "touch /tmp/a.txt &&", " wc -l"]);
        assert_eq!(dialog.question.as_deref(), Some("Do you want to proceed?"));
        assert_eq!(
            labels(&dialog),
            [
                "Yes",
                "Yes, and allow /private/etc access and touch /tmp/a.txt commands",
                "Yes, and switch to auto mode · auto mode handles",
                "No"
            ]
        );
        assert_eq!((dialog.selected, dialog.cancel, dialog.clipped, dialog.input), (1, true, false, false));
    }

    #[test]
    fn questions_keep_their_descriptions_and_text_options_are_marked() {
        let rows = [
            RULE,
            "  Ask · Color",
            "",
            "  Which color do you prefer?",
            "    1. Red",
            "       A warm one that has a fairly long description so",
            "       that it wraps",
            "    2. Blue",
            "  ❯ 3. Type something else",
            "",
            "  ↑/↓ to navigate · enter to submit · esc to cancel",
        ];
        let mut parser = screen(60, &rows);
        parser.process(b"\x1b[9;8H");
        let dialog = parse_dialog(parser.screen()).unwrap();
        assert_eq!(labels(&dialog), ["Red", "Blue", "Type something else"]);
        assert_eq!(dialog.options[0].detail.as_deref(), Some("A warm one that has a fairly long description so that it wraps"));
        assert!(dialog.input);
        parser.process(b"\x1b[9;3H");
        assert!(!parse_dialog(parser.screen()).unwrap().input);
    }

    #[test]
    fn an_unnumbered_dialog_is_read_too() {
        let rows = [RULE, " Trust this folder?", "", " /tmp/repo", "", " Files here can run code.", "", " ❯ No, exit", "   Yes, I trust this folder", "", " enter to confirm · esc to cancel"];
        let dialog = parse_dialog(screen(60, &rows).screen()).unwrap();
        assert_eq!(dialog.title.as_deref(), Some("Trust this folder?"));
        assert_eq!(dialog.body, ["/tmp/repo", "", "Files here can run code."]);
        assert_eq!(dialog.question, None);
        assert_eq!(labels(&dialog), ["No, exit", "Yes, I trust this folder"]);
        assert_eq!(dialog.selected, 0);
    }

    #[test]
    fn what_is_not_one_plain_list_stays_with_the_terminal() {
        // Checkboxes.
        assert!(parse_dialog(screen(60, &[RULE, " Which?", " ❯ 1. [ ] Red", "   2. [ ] Blue", "      Submit", "", " space to toggle · esc to cancel"]).screen()).is_none());
        // A list scrolled past its first or last option.
        assert!(parse_dialog(screen(60, &[RULE, " Pick?", " ↑ 3. C", " ❯ 4. D", "   5. E", "", " esc to cancel"]).screen()).is_none());
        assert!(parse_dialog(screen(60, &[RULE, " Pick?", " ❯ 1. A", "   2. B", " ↓ 3. C", "", " esc to cancel"]).screen()).is_none());
        // Text typed in the prompt box, and an earlier message above it.
        let typed = screen(60, &["Do you want this?", RULE, "❯ 1. one", "  2. two", RULE, "  ⏸ manual mode on · ? for shortcuts"]);
        assert!(parse_dialog(typed.screen()).is_none());
        let mut idle = screen(60, &["❯ 1. one", "  2. two", "", "Do you want to go on, or not? 1. yes 2. no", RULE, "❯", RULE, "  ⏵⏵ auto mode on (shift+tab to cycle)"]);
        idle.process(b"\x1b[6;3H");
        assert!(parse_dialog(idle.screen()).is_none());
        assert!(!modal_open(idle.screen()), "a question in the conversation is not a dialog");
        assert!(can_inject(idle.screen(), false, false));
    }

    #[test]
    fn the_footer_names_the_permission_mode() {
        let mode = |line: &str| footer_mode(screen(80, &[RULE, "❯", RULE, line]).screen());
        assert_eq!(mode("  ⏵⏵ auto mode on (shift+tab to cycle)").as_deref(), Some("auto"));
        assert_eq!(mode("  ⏵⏵ accept edits on (shift+tab to cycle)").as_deref(), Some("acceptEdits"));
        assert_eq!(mode("  ⏸ plan mode on (shift+tab to cycle)").as_deref(), Some("plan"));
        assert_eq!(mode("  ⏸ manual mode on · ? for shortcuts").as_deref(), Some("default"));
        assert_eq!(mode("  ⏵⏵ night shift on").as_deref(), Some("night shift"));
        assert_eq!(mode("  ? for shortcuts"), None);
    }

    #[test]
    fn an_answer_walks_to_its_option_and_confirms_once() {
        let at = |n: usize| parse_dialog(bash_dialog(n).screen());
        let start = Instant::now();
        let ms = |n: u64| start + Duration::from_millis(n);
        let mut dialogs = DialogTracker::default();
        dialogs.update(at(0), ms(0));
        let id = dialogs.open.clone().unwrap().id;
        dialogs.choose("another", 2, ms(0));
        dialogs.choose(&id, 9, ms(0));
        assert_eq!(dialogs.next_key(ms(0)), None, "a stale id or a missing option does nothing");

        dialogs.choose(&id, 2, ms(0));
        assert_eq!(dialogs.next_key(ms(0)), Some("down"));
        dialogs.update(at(0), ms(100));
        assert_eq!(dialogs.next_key(ms(100)), None, "waits for the marker to move");
        dialogs.update(at(1), ms(200));
        assert_eq!(dialogs.open.as_ref().unwrap().id, id, "moving the marker keeps the dialog");
        assert_eq!(dialogs.next_key(ms(200)), Some("down"));
        dialogs.update(at(2), ms(300));
        assert_eq!(dialogs.next_key(ms(300)), Some("enter"));
        dialogs.update(at(2), ms(400));
        assert!(dialogs.open.is_none(), "not offered again while Enter lands");
        assert_eq!(dialogs.next_key(ms(400)), None);
        dialogs.update(at(2), ms(2000));
        assert_ne!(dialogs.open.as_ref().unwrap().id, id, "the same request asked again is a new dialog");
    }

    #[test]
    fn an_answer_dies_with_its_dialog() {
        let mut dialogs = DialogTracker::default();
        let now = Instant::now();
        dialogs.update(parse_dialog(bash_dialog(0).screen()), now);
        let id = dialogs.open.clone().unwrap().id;
        dialogs.choose(&id, 3, now);
        dialogs.update(None, now);
        dialogs.update(parse_dialog(bash_dialog(3).screen()), now);
        assert_eq!(dialogs.next_key(now), None);

        let id = dialogs.open.clone().unwrap().id;
        dialogs.choose(&id, 0, now);
        assert_eq!(dialogs.next_key(now + ANSWER_TIMEOUT), None);
        assert!(dialogs.answer.is_none());
    }

    #[test]
    fn only_conversation_entries_are_relayed() {
        assert!(is_relayed(r#"{"type":"permission-mode","permissionMode":"plan"}"#));
        assert!(is_relayed(r#"{"sessionId":"x","message":{"type":"message"},"type":"assistant"}"#));
        assert!(!is_relayed(r#"{"type":"api-request-blob","data":"x"}"#));
        assert!(!is_relayed("not json"));
        assert!(!is_relayed(""));
    }

    #[test]
    fn a_model_states_a_limit_only_when_the_catalog_knows_every_target() {
        let windows = HashMap::from([("big".to_string(), 1_000_000), ("small".to_string(), 200_000)]);
        let target = |model: &str| api::GroupTarget { model: model.into(), account_id: None };
        let model = |name: &str, targets: &[&str]| api::GroupModel { name: name.into(), targets: targets.iter().map(|t| target(t)).collect() };
        let group = Group {
            id: String::new(),
            slug: "claude-code".into(),
            models: vec![model("mine", &["claude-code/big", "claude-code/small"]), model("big", &["claude-code/big", "other/big-2"]), model("empty", &[])],
            launch: None,
        };
        let limits: Vec<_> = models_with_windows(&group, &windows).into_iter().map(|m| (m.name, m.context_window)).collect();
        assert_eq!(limits, [("mine".into(), Some(200_000)), ("big".into(), None), ("empty".into(), None)]);
    }

    #[test]
    fn catalog_windows_are_read_from_either_cache_shape() {
        let dir = std::env::temp_dir().join(format!("kano-catalog-{}", new_session_id("test")));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("a-cc.json"), r#"{"catalog":{"config":{"id":"x","models":[{"id":"one","runtime":{"max_input_tokens":1000}}]}}}"#).unwrap();
        std::fs::write(dir.join("published.json"), r#"{"document":{"surfaces":{"cc":{"model_selector_config":[{"models":[{"id":"two","runtime":{"max_input_tokens":2000}},{"id":"three"}]}]}}}}"#).unwrap();
        std::fs::write(dir.join("broken.json"), "{").unwrap();
        let windows = catalog_windows(&dir);
        let _ = std::fs::remove_dir_all(&dir);
        assert_eq!(windows, HashMap::from([("one".to_string(), 1000), ("two".to_string(), 2000)]));
    }

    #[test]
    fn allowed_keys_map_to_terminal_bytes() {
        assert_eq!(key_bytes("enter"), Some(b"\r".as_slice()));
        assert_eq!(key_bytes("ctrl-c"), Some(b"\x03".as_slice()));
        assert_eq!(key_bytes("up"), Some(b"\x1b[A".as_slice()));
        assert_eq!(key_bytes("shift-tab"), Some(b"\x1b[Z".as_slice()));
        assert!(key_bytes("ctrl-d").is_none());
    }
}
