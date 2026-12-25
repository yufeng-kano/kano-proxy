//! Remote Control relay (docs/remote-control.md): an in-memory registry of launched
//! Claude Code sessions, a WebSocket from the CLI process and WebSockets from the
//! owner's browser. Relay only — nothing is persisted, logged or written to the DB.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use axum::extract::ws::{CloseFrame, Message, WebSocket, WebSocketUpgrade};
use axum::extract::{Path, State};
use axum::http::{header, HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use axum::{Json, Router};
use futures::{SinkExt, StreamExt};
use serde_json::{json, Value};
use tokio::sync::mpsc;

use crate::auth::session::SessionUser;
use crate::http::cors::is_app_origin;
use crate::http::errors::{admin_error as error, not_found};
use crate::AppState;

pub const MAX_TRANSCRIPT_LINES: usize = 2000;
pub const MAX_TRANSCRIPT_BYTES: usize = 4 * 1024 * 1024;
pub const MAX_TERMINAL_BYTES: usize = 64 * 1024;
pub const MAX_LINE_BYTES: usize = 2 * 1024 * 1024;
pub const MAX_PROMPT_BYTES: usize = 32 * 1024;
pub const MAX_VIEWERS: usize = 8;
pub const MAX_MODELS: usize = 100;
pub const MAX_DIALOG_BYTES: usize = 32 * 1024;

/// Keys a browser may press; the CLI maps the same names to terminal bytes.
const KEYS: [&str; 9] = [
    "up",
    "down",
    "enter",
    "escape",
    "y",
    "n",
    "space",
    "ctrl-c",
    "shift-tab",
];

/// Parameters verified by the CLI route before the socket is handed to the registry.
pub struct CliConnect {
    pub user_id: String,
    pub device_id: String,
    pub session_id: String,
}

#[derive(Clone, Default)]
pub struct RemoteControlRegistry {
    inner: Arc<Mutex<RegistryInner>>,
}

#[derive(Default)]
struct RegistryInner {
    sessions: HashMap<String, Arc<Session>>,
}

struct Session {
    state: Mutex<SessionState>,
}

struct SessionState {
    user_id: String,
    device_id: String,
    title: String,
    cwd: String,
    started_at: i64,
    updated_at: i64,
    status: Status,
    models: Vec<Value>,
    transcript: Vec<String>,
    transcript_bytes: usize,
    truncated: bool,
    terminal: String,
    generation: u64,
    cli: Option<mpsc::UnboundedSender<String>>,
    next_viewer: u64,
    viewers: HashMap<u64, mpsc::Sender<String>>,
}

/// What the CLI last read off the terminal. An older CLI sends neither a mode nor a dialog.
#[derive(Clone, Debug, Default, PartialEq)]
struct Status {
    status: String,
    queued: u32,
    permission_mode: Option<String>,
    /// Relayed as the CLI worded it: the page renders it as text, and an answer only names
    /// its id and an option index, which the CLI checks against its own screen.
    dialog: Option<Value>,
}

struct Hello {
    title: String,
    cwd: String,
    started_at: i64,
    status: Status,
    models: Vec<Value>,
    transcript: Vec<String>,
    truncated: bool,
    terminal: String,
}

struct Subscribe {
    snapshot: String,
    rx: mpsc::Receiver<String>,
    viewer_id: u64,
}

pub fn valid_session_id(id: &str) -> bool {
    (8..=64).contains(&id.len())
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
}

fn now_ms() -> i64 {
    crate::app::now_ms()
}

fn clip(value: Option<&Value>, max: usize) -> String {
    value
        .and_then(Value::as_str)
        .unwrap_or("")
        .chars()
        .take(max)
        .collect::<String>()
        .trim()
        .to_string()
}

fn bounded_transcript(lines: Vec<String>) -> (Vec<String>, bool) {
    let mut kept = Vec::new();
    let mut bytes = 0usize;
    let mut truncated = false;
    for line in lines.into_iter().rev() {
        if line.len() > MAX_LINE_BYTES
            || kept.len() >= MAX_TRANSCRIPT_LINES
            || bytes + line.len() + 1 > MAX_TRANSCRIPT_BYTES
        {
            truncated = true;
            continue;
        }
        bytes += line.len() + 1;
        kept.push(line);
    }
    kept.reverse();
    (kept, truncated)
}

fn parse_status(frame: &Value) -> Status {
    let text = |key: &str| Some(clip(frame.get(key), 64)).filter(|value| !value.is_empty());
    Status {
        status: text("status").unwrap_or_else(|| "ready".to_string()),
        queued: frame
            .get("queued")
            .and_then(Value::as_u64)
            .unwrap_or(0)
            .min(u32::MAX as u64) as u32,
        permission_mode: text("permission_mode"),
        dialog: frame
            .get("dialog")
            .filter(|dialog| dialog.is_object() && dialog.to_string().len() <= MAX_DIALOG_BYTES)
            .cloned(),
    }
}

/// The group's model names and, where the CLI knows one, their context limits; nothing else
/// a frame might carry is kept.
fn parse_models(frame: &Value) -> Vec<Value> {
    frame
        .get("models")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|model| {
            let name = clip(model.get("name"), 200);
            (!name.is_empty()).then(|| {
                json!({
                    "name": name,
                    "context_window": model.get("context_window").and_then(Value::as_u64),
                })
            })
        })
        .take(MAX_MODELS)
        .collect()
}

fn parse_hello(frame: &Value) -> Option<Hello> {
    let transcript = frame
        .get("transcript")
        .and_then(Value::as_array)
        .map(|items| {
            items
                .iter()
                .filter_map(Value::as_str)
                .map(str::to_string)
                .collect::<Vec<_>>()
        })
        .unwrap_or_default();
    let (transcript, truncated) = bounded_transcript(transcript);
    let terminal: String = frame
        .get("terminal")
        .and_then(Value::as_str)
        .unwrap_or("")
        .chars()
        .take(MAX_TERMINAL_BYTES)
        .collect();
    let title = {
        let value = clip(frame.get("title"), 200);
        if value.is_empty() {
            "Claude Code".to_string()
        } else {
            value
        }
    };
    Some(Hello {
        title,
        cwd: clip(frame.get("cwd"), 500),
        started_at: frame
            .get("started_at")
            .and_then(Value::as_i64)
            .unwrap_or_else(now_ms),
        status: parse_status(frame),
        models: parse_models(frame),
        transcript,
        truncated: truncated
            || frame
                .get("truncated")
                .and_then(Value::as_bool)
                .unwrap_or(false),
        terminal,
    })
}

fn meta_json(state: &SessionState, id: &str) -> Value {
    json!({
        "id": id,
        "title": state.title,
        "cwd": state.cwd,
        "started_at": state.started_at,
        "updated_at": state.updated_at,
        "status": state.status.status,
        "queued": state.status.queued,
        "permission_mode": state.status.permission_mode,
        "models": state.models,
    })
}

fn snapshot_json(id: &str, state: &SessionState, kind: &str) -> String {
    json!({
        "t": kind,
        "session": meta_json(state, id),
        "dialog": state.status.dialog,
        "transcript": state.transcript,
        "truncated": state.truncated,
        "terminal": state.terminal,
    })
    .to_string()
}

fn broadcast(state: &mut SessionState, frame: &str) {
    let mut dead = Vec::new();
    for (id, tx) in &state.viewers {
        if tx.try_send(frame.to_string()).is_err() {
            dead.push(*id);
        }
    }
    for id in dead {
        state.viewers.remove(&id);
    }
}

fn send_viewer(state: &SessionState, viewer_id: u64, frame: &str) {
    if let Some(tx) = state.viewers.get(&viewer_id) {
        let _ = tx.try_send(frame.to_string());
    }
}

impl RemoteControlRegistry {
    fn publish(
        &self,
        params: &CliConnect,
        hello: Hello,
        cmd_tx: mpsc::UnboundedSender<String>,
    ) -> Result<(Arc<Session>, u64), &'static str> {
        let mut inner = self.inner.lock().unwrap();
        let session = match inner.sessions.get(&params.session_id) {
            Some(session) => {
                if session.state.lock().unwrap().user_id != params.user_id {
                    return Err("session id belongs to another user");
                }
                session.clone()
            }
            None => {
                let session = Arc::new(Session {
                    state: Mutex::new(SessionState {
                        user_id: params.user_id.clone(),
                        device_id: params.device_id.clone(),
                        title: String::new(),
                        cwd: String::new(),
                        started_at: 0,
                        updated_at: 0,
                        status: Status::default(),
                        models: Vec::new(),
                        transcript: Vec::new(),
                        transcript_bytes: 0,
                        truncated: false,
                        terminal: String::new(),
                        generation: 0,
                        cli: None,
                        next_viewer: 0,
                        viewers: HashMap::new(),
                    }),
                });
                inner
                    .sessions
                    .insert(params.session_id.clone(), session.clone());
                session
            }
        };
        let mut state = session.state.lock().unwrap();
        state.device_id = params.device_id.clone();
        state.title = hello.title;
        state.cwd = hello.cwd;
        state.started_at = hello.started_at;
        state.updated_at = now_ms();
        state.status = hello.status;
        state.models = hello.models;
        state.transcript_bytes = hello.transcript.iter().map(|l| l.len() + 1).sum();
        state.transcript = hello.transcript;
        state.truncated = hello.truncated;
        state.terminal = hello.terminal;
        state.generation = state.generation.wrapping_add(1);
        let generation = state.generation;
        let old = state.cli.replace(cmd_tx);
        drop(old);
        let reset = snapshot_json(&params.session_id, &state, "reset");
        broadcast(&mut state, &reset);
        drop(state);
        Ok((session, generation))
    }

    fn disconnect(&self, session_id: &str, generation: u64) {
        let mut inner = self.inner.lock().unwrap();
        let Some(session) = inner.sessions.get(session_id).cloned() else {
            return;
        };
        let mut state = session.state.lock().unwrap();
        if state.generation != generation {
            return;
        }
        let offline = json!({"t": "offline"}).to_string();
        broadcast(&mut state, &offline);
        state.viewers.clear();
        state.cli = None;
        drop(state);
        inner.sessions.remove(session_id);
    }

    fn subscribe(&self, session_id: &str, user_id: &str) -> Option<Subscribe> {
        let session = self
            .inner
            .lock()
            .unwrap()
            .sessions
            .get(session_id)
            .cloned()?;
        let mut state = session.state.lock().unwrap();
        if state.user_id != user_id || state.viewers.len() >= MAX_VIEWERS {
            return None;
        }
        let (tx, rx) = mpsc::channel(128);
        let viewer_id = state.next_viewer;
        state.next_viewer = state.next_viewer.wrapping_add(1);
        let snapshot = snapshot_json(session_id, &state, "snapshot");
        state.viewers.insert(viewer_id, tx);
        Some(Subscribe {
            snapshot,
            rx,
            viewer_id,
        })
    }

    fn unsubscribe(&self, session_id: &str, viewer_id: u64) {
        let session = self.inner.lock().unwrap().sessions.get(session_id).cloned();
        if let Some(session) = session {
            session.state.lock().unwrap().viewers.remove(&viewer_id);
        }
    }

    fn append_line(&self, session_id: &str, generation: u64, line: String) {
        let session = self.inner.lock().unwrap().sessions.get(session_id).cloned();
        let Some(session) = session else { return };
        let mut state = session.state.lock().unwrap();
        if state.generation != generation || line.len() > MAX_LINE_BYTES {
            return;
        }
        state.updated_at = now_ms();
        state.transcript_bytes += line.len() + 1;
        state.transcript.push(line.clone());
        while state.transcript.len() > MAX_TRANSCRIPT_LINES
            || state.transcript_bytes > MAX_TRANSCRIPT_BYTES
        {
            if state.transcript.is_empty() {
                break;
            }
            let removed = state.transcript.remove(0);
            state.transcript_bytes = state.transcript_bytes.saturating_sub(removed.len() + 1);
            state.truncated = true;
        }
        let frame = json!({"t": "line", "line": line}).to_string();
        broadcast(&mut state, &frame);
    }

    fn update_terminal(&self, session_id: &str, generation: u64, terminal: String) {
        if terminal.len() > MAX_TERMINAL_BYTES {
            return;
        }
        let session = self.inner.lock().unwrap().sessions.get(session_id).cloned();
        let Some(session) = session else { return };
        let mut state = session.state.lock().unwrap();
        if state.generation != generation || state.terminal == terminal {
            return;
        }
        state.updated_at = now_ms();
        state.terminal = terminal;
        let frame = json!({"t": "terminal", "text": state.terminal}).to_string();
        broadcast(&mut state, &frame);
    }

    fn update_status(&self, session_id: &str, generation: u64, status: Status) {
        let session = self.inner.lock().unwrap().sessions.get(session_id).cloned();
        let Some(session) = session else { return };
        let mut state = session.state.lock().unwrap();
        if state.generation != generation || state.status == status {
            return;
        }
        state.updated_at = now_ms();
        state.status = status;
        let frame = json!({
            "t": "status",
            "status": state.status.status,
            "queued": state.status.queued,
            "permission_mode": state.status.permission_mode,
            "dialog": state.status.dialog,
        })
        .to_string();
        broadcast(&mut state, &frame);
    }

    fn viewer_frame(&self, session_id: &str, user_id: &str, viewer_id: u64, frame: &Value) {
        let session = self.inner.lock().unwrap().sessions.get(session_id).cloned();
        let Some(session) = session else { return };
        let state = session.state.lock().unwrap();
        if state.user_id != user_id {
            return;
        }
        let Some(cli) = state.cli.clone() else {
            send_viewer(
                &state,
                viewer_id,
                &json!({"t": "error", "message": "session is offline"}).to_string(),
            );
            return;
        };
        let command = match frame.get("t").and_then(Value::as_str) {
            Some("prompt") => {
                let text = frame.get("text").and_then(Value::as_str).unwrap_or("");
                if text.is_empty() || text.len() > MAX_PROMPT_BYTES {
                    send_viewer(
                        &state,
                        viewer_id,
                        &json!({"t": "error", "message": "prompt is empty or too long"})
                            .to_string(),
                    );
                    return;
                }
                json!({"t": "prompt", "text": text})
            }
            Some("key") => {
                let key = frame.get("key").and_then(Value::as_str).unwrap_or("");
                if !KEYS.contains(&key) {
                    send_viewer(
                        &state,
                        viewer_id,
                        &json!({"t": "error", "message": "unknown key"}).to_string(),
                    );
                    return;
                }
                json!({"t": "key", "key": key})
            }
            Some("answer") => {
                let dialog = clip(frame.get("dialog"), 64);
                let Some(option) = frame.get("option").and_then(Value::as_u64) else {
                    return;
                };
                if dialog.is_empty() {
                    return;
                }
                json!({"t": "answer", "dialog": dialog, "option": option})
            }
            _ => return,
        };
        if cli.send(command.to_string()).is_err() {
            send_viewer(
                &state,
                viewer_id,
                &json!({"t": "error", "message": "session is offline"}).to_string(),
            );
        }
    }

    fn list_for_user(&self, user_id: &str) -> Vec<Value> {
        let entries: Vec<(String, Arc<Session>)> = self
            .inner
            .lock()
            .unwrap()
            .sessions
            .iter()
            .map(|(id, s)| (id.clone(), s.clone()))
            .collect();
        let mut out = Vec::new();
        for (id, session) in entries {
            let state = session.state.lock().unwrap();
            if state.user_id == user_id {
                out.push(meta_json(&state, &id));
            }
        }
        out.sort_by(|a, b| b["updated_at"].as_i64().cmp(&a["updated_at"].as_i64()));
        out
    }
}

/// `/api/remote-control` — session-authenticated browser surface.
pub fn api_routes() -> Router<AppState> {
    Router::new()
        .route("/sessions", get(list_sessions))
        .route("/sessions/{id}/stream", get(stream))
}

async fn list_sessions(State(state): State<AppState>, session: SessionUser) -> Response {
    Json(json!({ "sessions": state.remote_control().list_for_user(&session.user.id) }))
        .into_response()
}

async fn stream(
    State(state): State<AppState>,
    session: SessionUser,
    Path(id): Path<String>,
    headers: HeaderMap,
    upgrade: Result<WebSocketUpgrade, axum::extract::ws::rejection::WebSocketUpgradeRejection>,
) -> Response {
    let origin = headers
        .get(header::ORIGIN)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("");
    if !is_app_origin(&state.config().app_url, origin) {
        return error(StatusCode::FORBIDDEN, "forbidden origin");
    }
    let upgrade = match upgrade {
        Ok(upgrade) => upgrade,
        Err(rejection) => return rejection.into_response(),
    };
    let Some(subscribed) = state.remote_control().subscribe(&id, &session.user.id) else {
        return not_found();
    };
    let registry = state.remote_control().clone();
    let user_id = session.user.id.clone();
    upgrade
        .on_upgrade(move |socket| browser_socket(socket, registry, id, user_id, subscribed))
        .into_response()
}

async fn browser_socket(
    socket: WebSocket,
    registry: RemoteControlRegistry,
    session_id: String,
    user_id: String,
    subscribed: Subscribe,
) {
    let (mut sink, mut stream) = socket.split();
    let Subscribe {
        snapshot,
        mut rx,
        viewer_id,
    } = subscribed;
    let writer = tokio::spawn(async move {
        if sink.send(Message::Text(snapshot.into())).await.is_err() {
            return;
        }
        while let Some(frame) = rx.recv().await {
            if sink.send(Message::Text(frame.into())).await.is_err() {
                break;
            }
        }
    });
    while let Some(message) = stream.next().await {
        let Ok(message) = message else { break };
        match message {
            Message::Text(text) => {
                if text.len() > MAX_PROMPT_BYTES + 4096 {
                    continue;
                }
                let Ok(frame) = serde_json::from_str::<Value>(&text) else {
                    continue;
                };
                registry.viewer_frame(&session_id, &user_id, viewer_id, &frame);
            }
            Message::Close(_) => break,
            Message::Ping(_) | Message::Pong(_) | Message::Binary(_) => {}
        }
    }
    registry.unsubscribe(&session_id, viewer_id);
    writer.abort();
}

/// CLI half: called by `/cli/v1/remote-control/connect/{sessionId}` after device auth.
pub fn connect_cli(state: &AppState, params: CliConnect, upgrade: WebSocketUpgrade) -> Response {
    let registry = state.remote_control().clone();
    upgrade
        .on_upgrade(move |socket| cli_socket(socket, registry, params))
        .into_response()
}

async fn cli_socket(socket: WebSocket, registry: RemoteControlRegistry, params: CliConnect) {
    let (mut sink, mut stream) = socket.split();
    let hello = match tokio::time::timeout(std::time::Duration::from_secs(5), stream.next()).await {
        Ok(Some(Ok(Message::Text(text)))) => serde_json::from_str::<Value>(&text)
            .ok()
            .and_then(|v| parse_hello(&v)),
        _ => None,
    };
    let Some(hello) = hello else {
        let _ = sink
            .send(Message::Close(Some(CloseFrame {
                code: 1008,
                reason: "hello required".into(),
            })))
            .await;
        return;
    };
    let (cmd_tx, mut cmd_rx) = mpsc::unbounded_channel::<String>();
    let (session, generation) = match registry.publish(&params, hello, cmd_tx) {
        Ok(published) => published,
        Err(_) => {
            let _ = sink
                .send(Message::Close(Some(CloseFrame {
                    code: 1008,
                    reason: "session conflict".into(),
                })))
                .await;
            return;
        }
    };
    let _ = session;
    let mut writer = tokio::spawn(async move {
        while let Some(command) = cmd_rx.recv().await {
            if sink.send(Message::Text(command.into())).await.is_err() {
                break;
            }
        }
    });
    let mut write_done = false;
    loop {
        tokio::select! {
            _ = &mut writer => { write_done = true; break; }
            message = stream.next() => {
                let Some(message) = message else { break };
                let Ok(message) = message else { break };
                match message {
                    Message::Text(text) => {
                        let Ok(frame) = serde_json::from_str::<Value>(&text) else { continue };
                        match frame.get("t").and_then(Value::as_str) {
                            Some("line") => {
                                if let Some(line) = frame.get("line").and_then(Value::as_str) {
                                    registry.append_line(&params.session_id, generation, line.to_string());
                                }
                            }
                            Some("terminal") => {
                                if let Some(text) = frame.get("text").and_then(Value::as_str) {
                                    registry.update_terminal(&params.session_id, generation, text.to_string());
                                }
                            }
                            Some("status") => {
                                registry.update_status(&params.session_id, generation, parse_status(&frame));
                            }
                            Some("ping") => {}
                            Some("bye") => break,
                            _ => {}
                        }
                    }
                    Message::Close(_) => break,
                    Message::Ping(_) | Message::Pong(_) | Message::Binary(_) => {}
                }
            }
        }
    }
    registry.disconnect(&params.session_id, generation);
    if !write_done {
        writer.abort();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn params(id: &str, user: &str) -> CliConnect {
        CliConnect {
            user_id: user.into(),
            device_id: "device-1".into(),
            session_id: id.into(),
        }
    }

    fn hello() -> Hello {
        Hello {
            title: "Claude Code — repo".into(),
            cwd: "/tmp/repo".into(),
            started_at: 1000,
            status: Status {
                status: "ready".into(),
                ..Status::default()
            },
            models: Vec::new(),
            transcript: vec!["{\"type\":\"user\"}".into()],
            truncated: false,
            terminal: "❯ ".into(),
        }
    }

    #[test]
    fn a_published_session_is_listed_owned_and_relayed() {
        let registry = RemoteControlRegistry::default();
        let (cmd_tx, mut cmd_rx) = mpsc::unbounded_channel();
        let (_session, generation) = registry
            .publish(&params("session-1234", "user-a"), hello(), cmd_tx)
            .unwrap();
        let listed = registry.list_for_user("user-a");
        assert_eq!(listed.len(), 1);
        assert_eq!(listed[0]["id"], "session-1234");
        assert_eq!(listed[0]["title"], "Claude Code — repo");
        assert!(registry.list_for_user("user-b").is_empty());

        let subscribed = registry.subscribe("session-1234", "user-a").unwrap();
        assert!(subscribed.snapshot.contains("\"t\":\"snapshot\""));
        assert!(registry.subscribe("session-1234", "user-b").is_none());

        registry.viewer_frame(
            "session-1234",
            "user-a",
            subscribed.viewer_id,
            &json!({"t":"prompt","text":"hello"}),
        );
        let forwarded = cmd_rx.try_recv().expect("prompt reaches the CLI");
        assert_eq!(
            serde_json::from_str::<Value>(&forwarded).unwrap()["text"],
            "hello"
        );

        registry.append_line(
            "session-1234",
            generation,
            "{\"type\":\"assistant\"}".into(),
        );
        let mut subscribed = subscribed;
        let line = subscribed.rx.try_recv().unwrap();
        assert!(line.contains("\"t\":\"line\""));

        registry.disconnect("session-1234", generation);
        assert!(registry.list_for_user("user-a").is_empty());
    }

    #[test]
    fn another_user_cannot_take_a_session_id_and_bounds_are_applied() {
        let registry = RemoteControlRegistry::default();
        let (cmd_tx, _cmd_rx) = mpsc::unbounded_channel();
        let (session, _) = registry
            .publish(&params("session-1234", "user-a"), hello(), cmd_tx)
            .unwrap();
        let (other_tx, _other_rx) = mpsc::unbounded_channel();
        assert!(registry
            .publish(&params("session-1234", "user-b"), hello(), other_tx)
            .is_err());

        {
            let mut state = session.state.lock().unwrap();
            state.transcript = (0..MAX_TRANSCRIPT_LINES + 10)
                .map(|i| i.to_string())
                .collect();
            state.transcript_bytes = state.transcript.iter().map(|l| l.len() + 1).sum();
        }
        let generation = session.state.lock().unwrap().generation;
        registry.append_line("session-1234", generation, "last".into());
        let state = session.state.lock().unwrap();
        assert!(state.transcript.len() <= MAX_TRANSCRIPT_LINES);
        assert!(state.truncated);
        assert_eq!(state.transcript.last().unwrap(), "last");
    }

    #[test]
    fn models_mode_and_dialog_reach_the_browser_and_an_answer_the_cli() {
        let registry = RemoteControlRegistry::default();
        let (cmd_tx, mut cmd_rx) = mpsc::unbounded_channel();
        let hello = parse_hello(&json!({
            "t": "hello",
            "title": "Claude Code — repo",
            "status": "ready",
            "permission_mode": "plan",
            "models": [
                {"name": "any name", "context_window": 1000, "key": "never kept"},
                {"name": "no limit"},
                {"name": ""},
            ],
        }))
        .unwrap();
        let (_session, generation) = registry
            .publish(&params("session-1234", "user-a"), hello, cmd_tx)
            .unwrap();
        let listed = registry.list_for_user("user-a");
        assert_eq!(listed[0]["permission_mode"], "plan");
        assert_eq!(
            listed[0]["models"],
            json!([{"name": "any name", "context_window": 1000}, {"name": "no limit", "context_window": null}])
        );

        let mut subscribed = registry.subscribe("session-1234", "user-a").unwrap();
        let dialog = json!({"id": "1", "question": "Do you want to proceed?", "options": [{"label": "Yes"}, {"label": "No"}]});
        let status = json!({"t": "status", "status": "attention", "permission_mode": "default", "dialog": dialog});
        registry.update_status("session-1234", generation, parse_status(&status));
        let frame: Value = serde_json::from_str(&subscribed.rx.try_recv().unwrap()).unwrap();
        assert_eq!(frame["dialog"], dialog);
        assert_eq!(frame["permission_mode"], "default");
        registry.update_status("session-1234", generation, parse_status(&status));
        assert!(
            subscribed.rx.try_recv().is_err(),
            "an unchanged status is not repeated"
        );

        let mut send = |frame: Value| {
            registry.viewer_frame("session-1234", "user-a", subscribed.viewer_id, &frame);
            cmd_rx
                .try_recv()
                .ok()
                .map(|text| serde_json::from_str::<Value>(&text).unwrap())
        };
        assert_eq!(
            send(json!({"t": "answer", "dialog": "1", "option": 1})),
            Some(json!({"t": "answer", "dialog": "1", "option": 1}))
        );
        assert_eq!(
            send(json!({"t": "answer", "dialog": "1", "option": -1})),
            None
        );
        assert_eq!(send(json!({"t": "answer", "option": 1})), None);
        assert_eq!(
            send(json!({"t": "key", "key": "shift-tab"})),
            Some(json!({"t": "key", "key": "shift-tab"}))
        );
        assert_eq!(send(json!({"t": "key", "key": "ctrl-d"})), None);
    }

    #[test]
    fn an_oversized_dialog_and_an_older_cli_fall_back_to_the_terminal() {
        let big =
            json!({"status": "attention", "dialog": {"body": ["x".repeat(MAX_DIALOG_BYTES)]}});
        assert_eq!(parse_status(&big).dialog, None);
        let old = parse_status(&json!({"status": "working", "queued": 2}));
        assert_eq!((old.status.as_str(), old.queued), ("working", 2));
        assert_eq!((old.permission_mode, old.dialog), (None, None));
    }

    #[test]
    fn invalid_session_ids_and_keys_are_refused() {
        assert!(valid_session_id("12345678-abcd-4abc-8abc-abcdefabcdef"));
        assert!(!valid_session_id("short"));
        assert!(!valid_session_id("../escape"));
    }
}
