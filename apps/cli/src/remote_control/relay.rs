//! The session as the server sees it: what is kept for a reconnect, and the WebSocket that
//! carries it out and brings commands back.

use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use futures_util::{SinkExt, StreamExt};
use serde::Serialize;
use serde_json::json;
use tokio::sync::mpsc;
use tokio_tungstenite::tungstenite::client::IntoClientRequest;
use tokio_tungstenite::tungstenite::Message as WsMessage;

use super::screen::Dialog;
use super::{now_ms, SessionModel};
use crate::api;
use crate::state::StateFile;

const MAX_TRANSCRIPT_LINES: usize = 2000;
const MAX_TRANSCRIPT_BYTES: usize = 4 * 1024 * 1024;
pub(super) const MAX_LINE_BYTES: usize = 1024 * 1024;
const MAX_TERMINAL_BYTES: usize = 64 * 1024;

/// What the screen says right now, sent as one `status` frame.
#[derive(Clone, Debug, Default, PartialEq, Serialize)]
pub(super) struct Status {
    pub(super) status: String,
    pub(super) queued: u32,
    /// The mode named by Claude Code's footer; none until it has shown one.
    pub(super) permission_mode: Option<String>,
    pub(super) dialog: Option<OpenDialog>,
}

/// A dialog as the web page sees it: `id` changes whenever the dialog does, so an answer can
/// only reach the one it was given for.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub(super) struct OpenDialog {
    pub(super) id: String,
    #[serde(flatten)]
    pub(super) dialog: Dialog,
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

pub(super) struct Shared {
    inner: Mutex<SharedInner>,
}

impl Shared {
    pub(super) fn new(title: &str, cwd: &str, models: Vec<SessionModel>, frames: mpsc::UnboundedSender<String>) -> Self {
        Self {
            inner: Mutex::new(SharedInner {
                title: title.chars().take(200).collect(),
                cwd: cwd.chars().take(500).collect(),
                started_at: now_ms(),
                status: Status { status: "starting".to_string(), ..Status::default() },
                models,
                transcript: Vec::new(),
                transcript_bytes: 0,
                truncated: false,
                terminal: String::new(),
                frames,
            }),
        }
    }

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

    pub(super) fn line(&self, line: String) {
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

    pub(super) fn terminal(&self, text: String) {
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

    pub(super) fn status(&self, status: Status) {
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

pub(super) enum RemoteCommand {
    Prompt(String),
    Key(String),
    /// Choose option `option` (0-based) of the dialog with this id.
    Answer { dialog: String, option: usize },
}

pub(super) async fn websocket_loop(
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
        if sink.send(WsMessage::Text(hello)).await.is_err() {
            tokio::time::sleep(backoff).await;
            continue;
        }
        loop {
            tokio::select! {
                frame = frames.recv() => {
                    let Some(frame) = frame else { return };
                    if sink.send(WsMessage::Text(frame)).await.is_err() {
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
