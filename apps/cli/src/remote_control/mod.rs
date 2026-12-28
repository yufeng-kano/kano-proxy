//! Remote Control PTY runner and relay client (docs/remote-control.md).
//!
//! Claude Code runs under a pseudo-terminal owned by the launch: the local terminal
//! still receives every byte in raw mode, while the same session is mirrored to the
//! server and accepts queued prompts and key presses from the web page.

mod relay;
mod screen;
mod session;
#[cfg(test)]
mod tests;
mod transcript;

use std::collections::HashMap;
use std::ffi::OsString;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
#[cfg(unix)]
use std::time::Instant;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use anyhow::{Context, Result};
use portable_pty::{native_pty_system, CommandBuilder, PtySize};
use serde::Serialize;
use tokio::sync::mpsc;

use crate::agents::launch::signals::{Got, Signals};
use crate::agents::launch::Exit;
use crate::api::Group;

use relay::{websocket_loop, RemoteCommand, Shared};
use session::Session;
use transcript::{claude_config_dir, watch_transcript};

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

/// What `reader` yields, read on a thread of its own: neither a PTY nor stdin can be awaited.
fn read_in_background(mut reader: impl Read + Send + 'static, size: usize) -> mpsc::UnboundedReceiver<Vec<u8>> {
    let (tx, rx) = mpsc::unbounded_channel();
    std::thread::spawn(move || {
        let mut buf = vec![0u8; size];
        while let Ok(n @ 1..) = reader.read(&mut buf) {
            if tx.send(buf[..n].to_vec()).is_err() {
                break;
            }
        }
    });
    rx
}

/// Claude Code's own output, on the local terminal.
fn show(bytes: &[u8]) {
    let mut out = std::io::stdout().lock();
    let _ = out.write_all(bytes);
    let _ = out.flush();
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
    let reader = pair
        .master
        .try_clone_reader()
        .context("cannot read the pty")?;
    let writer = pair.master.take_writer().context("cannot write the pty")?;
    drop(pair.slave);

    let mut pty_rx = read_in_background(reader, 8192);
    let mut stdin_rx = read_in_background(std::io::stdin(), 4096);

    let (frames_tx, frames_rx) = mpsc::unbounded_channel::<String>();
    let title = {
        let base = cwd
            .file_name()
            .and_then(|s| s.to_str())
            .filter(|s| !s.is_empty())
            .unwrap_or("Claude Code");
        format!("Claude Code — {base}")
    };
    let shared = Arc::new(Shared::new(&title, &cwd.display().to_string(), models, frames_tx));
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

    let mut session = Session::new(rows, cols, writer);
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
                show(&bytes);
                session.output(&bytes);
            }
            raw = stdin_rx.recv() => {
                let Some(bytes) = raw else { continue };
                // Ctrl-Z, plain or in the terminal's extended key encoding.
                #[cfg(unix)]
                if bytes == [0x1a] || bytes == b"\x1b[122;5u" {
                    suspend_at = Some(Instant::now() + SUSPEND_DELAY);
                }
                session.typed(&bytes);
            }
            raw = lines_rx.recv() => {
                if let Some(line) = raw { shared.line(line); }
            }
            raw = commands_rx.recv() => {
                if let Some(command) = raw { session.command(command); }
            }
            _ = ticker.tick() => {
                #[cfg(unix)]
                if suspend_at.is_some_and(|at| at <= Instant::now()) {
                    suspend_at = None;
                    suspend(child_pid);
                }
                if let Ok((cols, rows)) = crossterm::terminal::size() {
                    if session.resize(rows, cols) {
                        let _ = pair.master.resize(PtySize { rows, cols, pixel_width: 0, pixel_height: 0 });
                    }
                }
                if let Some(text) = session.changed_terminal() {
                    shared.terminal(text);
                }
                shared.status(session.tick());
            }
        }
    };

    while let Ok(bytes) = pty_rx.try_recv() {
        show(&bytes);
    }
    stop_watcher.store(true, Ordering::Relaxed);
    ws_task.abort();
    let _ = watcher.join();
    drop(_raw);
    result
}
