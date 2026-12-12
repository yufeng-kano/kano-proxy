//! The long-running tunnel (docs/cli.md § Runtime behavior): one WebSocket
//! per registered provider, protocol v1, streaming both directions
//! chunk-for-chunk with no whole-body buffering. Reconnects forever on
//! network failures (1s → 60s full-jitter backoff, started over by every
//! socket that stayed up 30 s); `1012` (the server is restarting) on such a
//! socket reconnects on a short cadence; `4003` refreshes the token silently; `4001` drops the
//! provider (another `start` owns it). A refresh that could not reach the
//! server is retried like the socket; a 401 exits with a message to run
//! `kano-proxy login` again.

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use anyhow::{anyhow, Context, Result};
use futures_util::{SinkExt, StreamExt};
use tokio::sync::{mpsc, Mutex, Semaphore};
use tokio_tungstenite::tungstenite::client::IntoClientRequest;
use tokio_tungstenite::tungstenite::protocol::frame::coding::CloseCode;
use tokio_tungstenite::tungstenite::protocol::CloseFrame;
use tokio_tungstenite::tungstenite::Message;

use crate::api;
use crate::protocol::{
    decode_binary, encode_binary, encode_control, is_allowed_path, parse_control, ControlFrame,
    TUNNEL_PROTO, BODY_KIND_REQUEST, BODY_KIND_RESPONSE, CLOSE_REPLACED, CLOSE_SERVICE_RESTART,
    CLOSE_TOKEN_EXPIRED, MAX_CHUNK_BYTES,
};
use crate::state::{ProviderState, StateFile};

const HEARTBEAT: Duration = Duration::from_secs(30);
const ACCESS_TOKEN_REUSE: Duration = Duration::from_secs(50 * 60);
const BACKOFF_FIRST: Duration = Duration::from_secs(1);
const BACKOFF_CAP: Duration = Duration::from_secs(60);
/// How long after `1012` the short cadence lasts: a deploy restarts the server in seconds.
const RESTART_WINDOW: Duration = Duration::from_secs(120);
/// A socket up this long proves the server works: its end starts the backoff over. One the
/// server drops right after `hello` keeps the backoff growing instead.
const STABLE_AFTER: Duration = Duration::from_secs(30);

/// Shared access-token cache: one rotation serves every provider socket until
/// it nears expiry. `force_refresh` is the 4003 path.
pub struct TokenCache {
    file: Arc<StateFile>,
    cached: Mutex<Option<(String, Instant)>>,
}

impl TokenCache {
    pub fn new(file: Arc<StateFile>) -> Self {
        Self { file, cached: Mutex::new(None) }
    }

    pub async fn get(&self, force: bool) -> Result<String> {
        let mut cached = self.cached.lock().await;
        if !force {
            if let Some((token, at)) = cached.as_ref() {
                if at.elapsed() < ACCESS_TOKEN_REUSE {
                    return Ok(token.clone());
                }
            }
        }
        let token = api::fresh_access_token(&self.file).await?;
        *cached = Some((token.clone(), Instant::now()));
        Ok(token)
    }
}

/// Deterministic-enough full jitter without a rand dependency: subsecond
/// clock noise scaled into [0, cap].
fn jitter_ms(cap_ms: u64) -> u64 {
    let nanos = SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default().subsec_nanos() as u64;
    nanos % cap_ms.max(1)
}

/// The server rejects a whole out-of-bounds report and the CLI would then cache
/// it as "sent" and never retry — so the protocol bounds are applied locally
/// first: drop invalid ids, cap at 100, and say what was dropped.
fn sanitize_models_report(slug: &str, models: Vec<String>) -> Vec<String> {
    let mut out: Vec<String> = models
        .into_iter()
        .map(|m| m.trim().to_string())
        .filter(|m| {
            let ok = !m.is_empty() && m.len() <= 128 && !m.chars().any(char::is_whitespace);
            if !ok {
                eprintln!("[{slug}] dropping unreportable model id ({m:?})");
            }
            ok
        })
        .collect();
    if out.len() > 100 {
        eprintln!("[{slug}] local server lists {} models — reporting the first 100", out.len());
        out.truncate(100);
    }
    out
}

/// When to dial again (docs/cli.md § Runtime behavior): full-jitter exponential
/// backoff 1 s → 60 s, started over by every socket that stayed up `STABLE_AFTER`,
/// and a 0.5–1.5 s cadence for two minutes after a socket heard that the server is
/// restarting. A server that keeps saying so gets that window once, until a socket
/// stays up again.
struct ReconnectSchedule {
    backoff: Duration,
    restart_until: Option<Instant>,
}

impl ReconnectSchedule {
    fn new() -> Self {
        Self { backoff: BACKOFF_FIRST, restart_until: None }
    }

    /// A socket ended, `connected_at` being when it got its `hello`. Disconnects hours
    /// apart must not add up to a 60 s wait, so a socket that stayed up starts the backoff
    /// over; after `1012` the new process is starting, so it is looked for often.
    fn socket_ended(&mut self, connected_at: Option<Instant>, server_restarting: bool) {
        if stayed_up(connected_at) {
            self.backoff = BACKOFF_FIRST;
            self.restart_until = None;
        }
        // Any socket that got its `hello`, so a CLI started just before a deploy gets the
        // window too. Armed once: `restart_until` stays set after it runs out, until a
        // socket stays up again.
        if server_restarting && connected_at.is_some() && self.restart_until.is_none() {
            self.restart_until = Some(Instant::now() + RESTART_WINDOW);
        }
    }

    fn next_wait(&mut self) -> Duration {
        if self.restart_until.is_some_and(|until| Instant::now() < until) {
            return Duration::from_millis(500 + jitter_ms(1000));
        }
        // Full jitter inside the documented 1s → 60s cap: uniform in
        // (0, backoff], never backoff + jitter (which could double the
        // cap during a long outage).
        let cap_ms = self.backoff.as_millis() as u64;
        self.backoff = (self.backoff * 2).min(BACKOFF_CAP);
        Duration::from_millis(250 + jitter_ms(cap_ms.saturating_sub(250)))
    }
}

/// Whether a socket that got its `hello` at `connected_at` was up long enough to
/// prove the server works.
fn stayed_up(connected_at: Option<Instant>) -> bool {
    connected_at.is_some_and(|at| at.elapsed() >= STABLE_AFTER)
}

/// How a socket ended. `connected_at`: when it got its `hello`, if it did.
#[derive(Debug, PartialEq, Eq)]
enum SocketOutcome {
    /// Reconnect after backoff (network failure, unexpected close).
    Retry { connected_at: Option<Instant> },
    /// The server is restarting (1012).
    ServerRestart { connected_at: Option<Instant> },
    /// Refresh the token and reconnect: at once after a socket that stayed up, after the
    /// backoff otherwise (4003).
    RefreshAndRetry { connected_at: Option<Instant> },
    /// Another `start` took this provider over (4001) — stop, don't fight it.
    Replaced,
    /// Clean shutdown requested.
    Shutdown,
}

pub async fn run_provider(
    file: Arc<StateFile>,
    tokens: Arc<TokenCache>,
    provider: ProviderState,
    concurrency: usize,
    shutdown: Arc<AtomicBool>,
) -> Result<()> {
    let mut schedule = ReconnectSchedule::new();
    let mut force_refresh = false;
    loop {
        if shutdown.load(Ordering::SeqCst) {
            return Ok(());
        }
        let outcome = match tokens.get(force_refresh).await {
            Ok(token) => {
                force_refresh = false;
                run_socket(&file, &provider, &token, concurrency, &shutdown).await
            }
            // The server was unreachable or restarting when the refresh came due —
            // during a deploy it is down exactly as long as the socket is, so the
            // refresh waits for the same reconnect (docs/cli.md § Runtime behavior).
            Err(e) if api::is_transient(&e) => {
                eprintln!("[{}] token refresh failed ({e:#})", provider.slug);
                Ok(SocketOutcome::Retry { connected_at: None })
            }
            Err(e) => {
                // A rejected refresh is terminal: the device was revoked or
                // unregistered. Retrying cannot help (docs/cli.md).
                return Err(anyhow!("{}: sign-in rejected ({e:#}) — run `kano-proxy login` again", provider.slug));
            }
        };

        match outcome {
            Ok(SocketOutcome::Shutdown) => return Ok(()),
            Ok(SocketOutcome::Replaced) => {
                eprintln!("[{}] replaced by another `kano-proxy start` — dropping this provider", provider.slug);
                return Ok(());
            }
            Ok(SocketOutcome::RefreshAndRetry { connected_at }) => {
                force_refresh = true;
                schedule.socket_ended(connected_at, false);
                // A token expiring on schedule closes a socket that was up for most of an
                // hour. A 4003 right after `hello` again and again must not dial in a loop.
                if stayed_up(connected_at) {
                    continue;
                }
            }
            // run_socket returns Err only for terminal conditions (401 on
            // connect, protocol-version mismatch) — retrying those forever
            // would just hide the message the user needs to act on.
            Err(e) => return Err(anyhow!("{}: {e}", provider.slug)),
            Ok(SocketOutcome::ServerRestart { connected_at }) => {
                eprintln!("[{}] server restarting", provider.slug);
                schedule.socket_ended(connected_at, true);
            }
            Ok(SocketOutcome::Retry { connected_at }) => schedule.socket_ended(connected_at, false),
        }
        let wait = schedule.next_wait();
        eprintln!("[{}] reconnecting in {:.0?}", provider.slug, wait);
        tokio::select! {
            _ = tokio::time::sleep(wait) => {}
            _ = wait_for_shutdown(&shutdown) => return Ok(()),
        }
    }
}

struct InflightRequest {
    body_tx: Option<mpsc::Sender<Result<Vec<u8>, std::io::Error>>>,
    abort: tokio::task::AbortHandle,
}

type Registry = Arc<Mutex<HashMap<u32, InflightRequest>>>;

async fn run_socket(
    file: &Arc<StateFile>,
    provider: &ProviderState,
    access_token: &str,
    concurrency: usize,
    shutdown: &Arc<AtomicBool>,
) -> Result<SocketOutcome> {
    let state = file.load()?;
    let ws_base = state
        .base_url
        .replacen("https://", "wss://", 1)
        .replacen("http://", "ws://", 1);
    let url = format!("{}/cli/v1/connect/{}", ws_base, provider.id);
    let mut request = url.clone().into_client_request().context("bad connect URL")?;
    request
        .headers_mut()
        .insert("authorization", format!("Bearer {access_token}").parse().unwrap());

    let (stream, _res) = match tokio_tungstenite::connect_async(request).await {
        Ok(ok) => ok,
        Err(tokio_tungstenite::tungstenite::Error::Http(res)) if res.status() == 401 => {
            return Err(anyhow!("connect rejected (401)"));
        }
        Err(e) => {
            eprintln!("[{}] connect failed: {e}", provider.slug);
            return Ok(SocketOutcome::Retry { connected_at: None });
        }
    };
    let (mut sink, mut source) = stream.split();

    // Single writer: every task sends through this channel.
    let (out_tx, mut out_rx) = mpsc::channel::<Message>(64);
    let writer = tokio::spawn(async move {
        while let Some(msg) = out_rx.recv().await {
            let closing = matches!(msg, Message::Close(_));
            if sink.send(msg).await.is_err() {
                break;
            }
            if closing {
                let _ = sink.flush().await;
                break;
            }
        }
    });

    let registry: Registry = Arc::new(Mutex::new(HashMap::new()));
    let semaphore = Arc::new(Semaphore::new(concurrency));
    let http = api::client();

    // Heartbeat: text "ping", answered by the server with "pong" (docs/cli.md
    // § The tunnel registry).
    let hb_tx = out_tx.clone();
    let heartbeat = tokio::spawn(async move {
        loop {
            tokio::time::sleep(HEARTBEAT).await;
            if hb_tx.send(Message::Text("ping".into())).await.is_err() {
                break;
            }
        }
    });

    // Model report: push after hello, then re-check every 5 minutes and push
    // only on change (docs/cli.md § Model catalog).
    let models_tx = out_tx.clone();
    let models_provider = provider.clone();
    let models = tokio::spawn(async move {
        let mut last_sent: Option<Vec<String>> = None;
        loop {
            match api::probe_local_models(
                &models_provider.format,
                &models_provider.target,
                models_provider.target_key.as_deref(),
            )
            .await
            .map(|models| sanitize_models_report(&models_provider.slug, models))
            {
                Ok(models) if last_sent.as_ref() != Some(&models) => {
                    let frame = encode_control(&ControlFrame::Models { models: models.clone() });
                    if models_tx.send(Message::Text(frame)).await.is_err() {
                        break;
                    }
                    eprintln!("[{}] reported {} models", models_provider.slug, models.len());
                    last_sent = Some(models);
                }
                Ok(_) => {}
                Err(e) => eprintln!("[{}] models probe failed: {e}", models_provider.slug),
            }
            tokio::time::sleep(Duration::from_secs(300)).await;
        }
    });

    let outcome = read_loop(provider, &mut source, &out_tx, &registry, &semaphore, &http, shutdown).await;

    heartbeat.abort();
    models.abort();
    // Abort in-flight local requests — the server already faulted them when the
    // socket dropped, or is about to.
    for (_, inflight) in registry.lock().await.drain() {
        inflight.abort.abort();
    }
    if matches!(outcome, Ok(SocketOutcome::Shutdown)) {
        let _ = out_tx
            .send(Message::Close(Some(CloseFrame { code: CloseCode::Normal, reason: "".into() })))
            .await;
        let _ = tokio::time::timeout(Duration::from_secs(2), writer).await;
    } else {
        writer.abort();
    }
    outcome
}

async fn read_loop(
    provider: &ProviderState,
    source: &mut (impl StreamExt<Item = std::result::Result<Message, tokio_tungstenite::tungstenite::Error>> + Unpin),
    out_tx: &mpsc::Sender<Message>,
    registry: &Registry,
    semaphore: &Arc<Semaphore>,
    http: &reqwest::Client,
    shutdown: &Arc<AtomicBool>,
) -> Result<SocketOutcome> {
    let mut connected_at = None;
    loop {
        let msg = tokio::select! {
            msg = source.next() => msg,
            _ = wait_for_shutdown(shutdown) => return Ok(SocketOutcome::Shutdown),
        };
        let Some(msg) = msg else {
            return Ok(SocketOutcome::Retry { connected_at });
        };
        let msg = match msg {
            Ok(m) => m,
            Err(_) => return Ok(SocketOutcome::Retry { connected_at }),
        };
        match msg {
            Message::Text(text) => {
                if text == "pong" {
                    continue;
                }
                let Some(frame) = parse_control(&text) else { continue };
                match frame {
                    ControlFrame::Hello { proto, slug } => {
                        if proto != TUNNEL_PROTO {
                            return Err(anyhow!(
                                "server speaks protocol {proto}, this CLI speaks {TUNNEL_PROTO} — upgrade with `kano-proxy update`"
                            ));
                        }
                        eprintln!("[{}] connected (proto {proto})", slug);
                        connected_at = Some(Instant::now());
                    }
                    ControlFrame::Req { id, method, path, headers } => {
                        spawn_request(provider, id, method, path, headers, out_tx, registry, semaphore, http).await;
                    }
                    ControlFrame::ReqEnd { id } => {
                        // Body complete: close the request's body channel.
                        let mut reg = registry.lock().await;
                        if let Some(inflight) = reg.get_mut(&id) {
                            inflight.body_tx = None;
                        }
                    }
                    ControlFrame::Cancel { id } => {
                        let mut reg = registry.lock().await;
                        if let Some(inflight) = reg.remove(&id) {
                            inflight.abort.abort();
                        }
                    }
                    // Frames that only flow CLI → server; ignore echoes.
                    ControlFrame::Res { .. }
                    | ControlFrame::ResEnd { .. }
                    | ControlFrame::ResErr { .. }
                    | ControlFrame::Models { .. } => {}
                }
            }
            Message::Binary(data) => {
                let Some((id, kind, chunk)) = decode_binary(&data) else { continue };
                if kind != BODY_KIND_REQUEST {
                    continue;
                }
                let sender = {
                    let reg = registry.lock().await;
                    reg.get(&id).and_then(|r| r.body_tx.clone())
                };
                if let Some(tx) = sender {
                    // Backpressure: an unread body slows this read loop down,
                    // which is exactly the flow control the pipe needs.
                    let _ = tx.send(Ok(chunk.to_vec())).await;
                }
            }
            Message::Close(frame) => {
                let code = frame.as_ref().map(|f| u16::from(f.code)).unwrap_or(1000);
                return Ok(match code {
                    CLOSE_REPLACED => SocketOutcome::Replaced,
                    CLOSE_TOKEN_EXPIRED => SocketOutcome::RefreshAndRetry { connected_at },
                    CLOSE_SERVICE_RESTART => SocketOutcome::ServerRestart { connected_at },
                    _ => SocketOutcome::Retry { connected_at },
                });
            }
            _ => {}
        }
    }
}

async fn wait_for_shutdown(flag: &Arc<AtomicBool>) {
    while !flag.load(Ordering::SeqCst) {
        tokio::time::sleep(Duration::from_millis(150)).await;
    }
}

fn res_err(id: u32, reason: &str) -> Message {
    Message::Text(encode_control(&ControlFrame::ResErr { id, reason: reason.into() }))
}

#[allow(clippy::too_many_arguments)]
async fn spawn_request(
    provider: &ProviderState,
    id: u32,
    method: String,
    path: String,
    headers: std::collections::BTreeMap<String, String>,
    out_tx: &mpsc::Sender<Message>,
    registry: &Registry,
    semaphore: &Arc<Semaphore>,
    http: &reqwest::Client,
) {
    let out = out_tx.clone();
    // Both ends distrust the other: re-check the allowlist even though the server
    // already enforced it (docs/cli.md § Wire protocol).
    if !is_allowed_path(&provider.format, &path) {
        let _ = out.send(res_err(id, "aborted")).await;
        return;
    }
    let Ok(permit) = semaphore.clone().try_acquire_owned() else {
        // Should not happen — the server caps in-flight at the same bound — but
        // refuse locally rather than queueing.
        let _ = out.send(res_err(id, "aborted")).await;
        return;
    };

    let (body_tx, body_rx) = mpsc::channel::<Result<Vec<u8>, std::io::Error>>(8);
    let slug = provider.slug.clone();
    let target = provider.target.trim_end_matches('/').to_string();
    let target_key = provider.target_key.clone();
    let format = provider.format.clone();
    let registry_for_task = registry.clone();
    let http = http.clone();

    // Held until the entry is in: a request that fails at once must not remove itself
    // before it was inserted, which would leave its entry behind for the socket's life.
    let mut inflight = registry.lock().await;
    let handle = tokio::spawn(async move {
        let _permit = permit;
        let started = Instant::now();
        let url = format!("{target}{path}");
        let mut req = http.request(method.parse().unwrap_or(reqwest::Method::POST), &url);
        for (name, value) in &headers {
            // Auth is ours to add, never the tunnel's to smuggle.
            if name.eq_ignore_ascii_case("authorization") || name.eq_ignore_ascii_case("x-api-key") {
                continue;
            }
            req = req.header(name.as_str(), value.as_str());
        }
        if let Some(key) = &target_key {
            req = match format.as_str() {
                "anthropic" => req.header("x-api-key", key.as_str()),
                _ => req.bearer_auth(key),
            };
        }
        // GET/HEAD carry no body on this protocol (the server sends req_end with
        // no chunks) and some local servers reject a chunked body on them.
        if !matches!(method.as_str(), "GET" | "HEAD") {
            let body_stream = futures_util::stream::unfold(body_rx, |mut rx| async move {
                rx.recv().await.map(|item| (item, rx))
            });
            req = req.body(reqwest::Body::wrap_stream(body_stream));
        } else {
            drop(body_rx);
        }

        match req.send().await {
            Ok(res) => {
                let status = res.status().as_u16();
                let mut headers = std::collections::BTreeMap::new();
                if let Some(ct) = res.headers().get("content-type").and_then(|v| v.to_str().ok()) {
                    // Header reduction discipline: content-type only.
                    headers.insert("content-type".to_string(), ct.to_string());
                }
                let frame = encode_control(&ControlFrame::Res { id, status, headers });
                if out.send(Message::Text(frame)).await.is_err() {
                    return;
                }
                let mut body = res.bytes_stream();
                while let Some(chunk) = body.next().await {
                    match chunk {
                        Ok(bytes) => {
                            for part in bytes.chunks(MAX_CHUNK_BYTES) {
                                let frame = encode_binary(id, BODY_KIND_RESPONSE, part);
                                if out.send(Message::Binary(frame)).await.is_err() {
                                    return;
                                }
                            }
                        }
                        Err(_) => {
                            let _ = out.send(res_err(id, "aborted")).await;
                            registry_for_task.lock().await.remove(&id);
                            return;
                        }
                    }
                }
                let _ = out.send(Message::Text(encode_control(&ControlFrame::ResEnd { id }))).await;
                eprintln!("[{slug}] #{id} {method} {path} -> {status} ({}ms)", started.elapsed().as_millis());
            }
            Err(e) => {
                let reason = if e.is_connect() {
                    "connect_refused"
                } else if e.is_timeout() {
                    "timeout"
                } else {
                    "aborted"
                };
                let _ = out.send(res_err(id, reason)).await;
                eprintln!("[{slug}] #{id} {method} {path} -> local {reason} ({}ms)", started.elapsed().as_millis());
            }
        }
        registry_for_task.lock().await.remove(&id);
    });

    inflight.insert(id, InflightRequest { body_tx: Some(body_tx), abort: handle.abort_handle() });
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::AtomicUsize;

    use crate::state::State;

    fn provider() -> ProviderState {
        ProviderState {
            id: "cliprov_1".into(),
            slug: "my-mac".into(),
            format: "openai".into(),
            target: "http://127.0.0.1:9/v1".into(),
            target_key: None,
            expose: vec![],
        }
    }

    fn hello() -> Message {
        Message::Text(encode_control(&ControlFrame::Hello { proto: TUNNEL_PROTO, slug: "my-mac".into() }))
    }

    fn close(code: u16) -> Message {
        Message::Close(Some(CloseFrame { code: CloseCode::from(code), reason: "".into() }))
    }

    /// What the read loop makes of a socket that delivers `frames` and then ends.
    async fn outcome_of(frames: Vec<Message>) -> SocketOutcome {
        let mut source = futures_util::stream::iter(frames.into_iter().map(Ok));
        let (out_tx, _out_rx) = mpsc::channel(8);
        let registry: Registry = Arc::new(Mutex::new(HashMap::new()));
        let shutdown = Arc::new(AtomicBool::new(false));
        read_loop(&provider(), &mut source, &out_tx, &registry, &Arc::new(Semaphore::new(1)), &api::client(), &shutdown)
            .await
            .unwrap()
    }

    #[tokio::test]
    async fn a_service_restart_close_reads_as_a_server_restart() {
        let outcome = outcome_of(vec![hello(), close(CLOSE_SERVICE_RESTART)]).await;
        assert!(matches!(outcome, SocketOutcome::ServerRestart { connected_at: Some(_) }), "{outcome:?}");
    }

    #[tokio::test]
    async fn a_socket_that_ends_says_whether_it_had_connected() {
        assert!(matches!(outcome_of(vec![hello()]).await, SocketOutcome::Retry { connected_at: Some(_) }));
        assert!(matches!(outcome_of(vec![hello(), close(1011)]).await, SocketOutcome::Retry { connected_at: Some(_) }));
        assert_eq!(outcome_of(vec![]).await, SocketOutcome::Retry { connected_at: None });
    }

    fn up_for(duration: Duration) -> Option<Instant> {
        Instant::now().checked_sub(duration)
    }

    /// A schedule whose backoff has grown to the cap.
    fn backed_off() -> ReconnectSchedule {
        let mut schedule = ReconnectSchedule::new();
        for _ in 0..10 {
            assert!(schedule.next_wait() <= BACKOFF_CAP);
        }
        assert_eq!(schedule.backoff, BACKOFF_CAP);
        schedule
    }

    #[test]
    fn a_socket_that_stayed_up_starts_the_backoff_over() {
        let mut schedule = backed_off();
        schedule.socket_ended(up_for(STABLE_AFTER), false);
        assert!(schedule.next_wait() < BACKOFF_FIRST);
    }

    #[test]
    fn a_socket_the_server_drops_right_after_hello_keeps_the_backoff_growing() {
        let mut schedule = backed_off();
        schedule.socket_ended(Some(Instant::now()), false);
        assert_eq!(schedule.backoff, BACKOFF_CAP);
        schedule.socket_ended(None, false);
        assert_eq!(schedule.backoff, BACKOFF_CAP);
        // A 1012 before `hello` is not a server known to be restarting.
        schedule.socket_ended(None, true);
        assert_eq!(schedule.restart_until, None);
    }

    #[test]
    fn a_restarting_server_gets_one_short_window_until_a_socket_stays_up() {
        let mut schedule = backed_off();
        // A CLI started just before a deploy hears 1012 seconds after `hello`.
        schedule.socket_ended(Some(Instant::now()), true);
        let wait = schedule.next_wait();
        assert!(wait >= Duration::from_millis(500) && wait < Duration::from_millis(1500), "{wait:?}");
        // The window runs out and the server still closes every socket right after
        // `hello`: the backoff, never a second window.
        let ran_out = Instant::now();
        schedule.restart_until = Some(ran_out);
        schedule.socket_ended(Some(Instant::now()), true);
        assert_eq!(schedule.restart_until, Some(ran_out));
        assert_eq!(schedule.backoff, BACKOFF_CAP);
        // A socket that stayed up earns the next restart its own window.
        schedule.socket_ended(up_for(STABLE_AFTER), true);
        assert!(schedule.restart_until.is_some_and(|until| until > Instant::now()));
        assert_eq!(schedule.backoff, BACKOFF_FIRST);
    }

    #[test]
    fn a_server_restart_retries_on_the_short_cadence_then_backs_off_from_the_start() {
        let mut schedule = backed_off();
        schedule.socket_ended(up_for(Duration::from_secs(3600)), true);
        for _ in 0..50 {
            let wait = schedule.next_wait();
            assert!(wait >= Duration::from_millis(500) && wait < Duration::from_millis(1500), "{wait:?}");
        }
        // The window passed with no server: the ordinary backoff, from 1 s.
        schedule.restart_until = Some(Instant::now());
        assert!(schedule.next_wait() < BACKOFF_FIRST);
        assert_eq!(schedule.backoff, BACKOFF_FIRST * 2);
    }

    /// A server on loopback that answers every request with `status` and counts them.
    fn stub_server(status: &'static str) -> (String, Arc<AtomicUsize>) {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let base_url = format!("http://{}", listener.local_addr().unwrap());
        let hits = Arc::new(AtomicUsize::new(0));
        let counter = hits.clone();
        std::thread::spawn(move || {
            for mut socket in listener.incoming().flatten() {
                counter.fetch_add(1, Ordering::SeqCst);
                let mut request = [0u8; 4096];
                let _ = std::io::Read::read(&mut socket, &mut request);
                let answer = format!("HTTP/1.1 {status}\r\ncontent-length: 0\r\nconnection: close\r\n\r\n");
                let _ = std::io::Write::write_all(&mut socket, answer.as_bytes());
            }
        });
        (base_url, hits)
    }

    fn signed_in_state(name: &str, base_url: String) -> (Arc<StateFile>, std::path::PathBuf) {
        let dir = std::env::temp_dir().join(format!("kano-proxy-tunnel-{name}-{}", std::process::id()));
        let file = StateFile::new(dir.join("state.json"));
        file.save(&State {
            base_url,
            device_id: Some("dev_1".into()),
            refresh_token: Some("kpr_x".into()),
            ..Default::default()
        })
        .unwrap();
        (Arc::new(file), dir)
    }

    #[tokio::test]
    async fn a_refresh_during_a_server_restart_keeps_the_tunnel_running() {
        let (base_url, hits) = stub_server("502 Bad Gateway");
        let (file, dir) = signed_in_state("restart", base_url);
        let shutdown = Arc::new(AtomicBool::new(false));
        let tunnel = tokio::spawn(run_provider(file.clone(), Arc::new(TokenCache::new(file)), provider(), 1, shutdown.clone()));

        // The 502 is retried, not taken for a revoked device.
        tokio::time::timeout(Duration::from_secs(10), async {
            while hits.load(Ordering::SeqCst) < 2 {
                tokio::time::sleep(Duration::from_millis(50)).await;
            }
        })
        .await
        .expect("a second refresh attempt");
        assert!(!tunnel.is_finished());

        shutdown.store(true, Ordering::SeqCst);
        tokio::time::timeout(Duration::from_secs(2), tunnel).await.expect("stops at once").unwrap().unwrap();
        let _ = std::fs::remove_dir_all(dir);
    }

    #[tokio::test]
    async fn a_rejected_refresh_ends_the_tunnel() {
        let (base_url, hits) = stub_server("401 Unauthorized");
        let (file, dir) = signed_in_state("revoked", base_url);
        let shutdown = Arc::new(AtomicBool::new(false));
        let result = tokio::time::timeout(
            Duration::from_secs(5),
            run_provider(file.clone(), Arc::new(TokenCache::new(file)), provider(), 1, shutdown),
        )
        .await
        .expect("ends without retrying");
        assert!(result.is_err());
        assert_eq!(hits.load(Ordering::SeqCst), 1);
        let _ = std::fs::remove_dir_all(dir);
    }
}
