//! The in-process tunnel registry (docs/cli.md § The tunnel registry,
//! docs/rust-server.md: "a registry keyed by `cli_providers.id`").
//!
//! One live socket per `cli_providers.id`: a second connect replaces the first
//! with close `4001 replaced`, the access token's `exp` schedules a
//! `4003 token_expired` close, and a failed models-report write closes `4008`
//! retryably so the reconnect re-reports. A server shutdown drains every socket
//! with `1012 service_restart`, and a new process waits a startup grace for the
//! CLIs to come back before calling a provider offline. Persistence and the
//! reconnect bench clear are callbacks — this module never writes SQL.

use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use async_trait::async_trait;
use http::{HeaderMap, Method};

use super::mux::{
    agent_fault_response, MuxSocket, ModelsReportHook, OpenRequest, OutFrame, SocketClosed, TunnelFault, TunnelMux,
};
use super::protocol::{
    encode_control_frame, is_allowed_path, TunnelFaultReason, CliProviderFormat, ControlFrame, TUNNEL_PROTO,
    CLOSE_REPLACED, CLOSE_RETRY, CLOSE_SERVICE_RESTART, CLOSE_TOKEN_EXPIRED, FIRST_RES_TIMEOUT_MS,
};
use crate::upstream::transport::{ByteStream, TransportError, UpstreamRequest, UpstreamTransport};
use crate::upstream::UpstreamResponse;

/// Request headers forwarded down the tunnel — same reduction discipline as the codex relay.
const FORWARDED_REQUEST_HEADERS: [&str; 4] = ["content-type", "accept", "anthropic-version", "anthropic-beta"];

/// How long a new process waits for a CLI before calling its provider offline
/// (docs/cli.md § The tunnel registry, "Startup grace").
pub const STARTUP_GRACE: Duration = Duration::from_secs(10);

/// How often a drain looks again for sockets whose last request finished.
const DRAIN_POLL: Duration = Duration::from_millis(100);

/// How long a drain waits for its close frames to be written.
const DRAIN_FLUSH: Duration = Duration::from_secs(1);

/// What the route verified before the upgrade; the registry trusts these fields.
#[derive(Debug, Clone)]
pub struct ConnectParams {
    pub user_id: String,
    pub provider_id: String,
    pub slug: String,
    pub format: CliProviderFormat,
    /// Access-token `exp`, epoch milliseconds — the revocation close is scheduled here.
    pub token_exp_ms: i64,
}

/// Persists an agent-reported catalog to `cli_providers.models_json` +
/// `models_updated_at` (docs/cli.md § Model catalog). The db layer implements it.
#[async_trait]
pub trait ModelsSink: Send + Sync + 'static {
    async fn persist_models(&self, provider_id: &str, models: Vec<String>) -> anyhow::Result<()>;
}

/// Reconnect clears the bench on the provider's internal account row
/// (docs/cli.md § Failover semantics). The db layer implements it; failures are
/// best-effort.
#[async_trait]
pub trait ConnectObserver: Send + Sync + 'static {
    async fn on_connect(&self, user_id: &str, slug: &str, provider_id: &str);
}

/// One frame (or a close) for the socket writer task in `ws.rs`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SocketCommand {
    Frame(OutFrame),
    Close { code: u16, reason: &'static str },
}

pub type CommandSender = tokio::sync::mpsc::UnboundedSender<SocketCommand>;
pub type CommandReceiver = tokio::sync::mpsc::UnboundedReceiver<SocketCommand>;

struct ChannelSocket {
    tx: CommandSender,
}

impl MuxSocket for ChannelSocket {
    fn send(&self, frame: OutFrame) -> Result<(), SocketClosed> {
        self.tx.send(SocketCommand::Frame(frame)).map_err(|_| SocketClosed)
    }
}

/// One live CLI socket. Held by the registry and by its `ws.rs` task; the
/// writer half is the command channel.
pub struct Connection {
    params: ConnectParams,
    mux: TunnelMux,
    tx: CommandSender,
    expiry_timer: Mutex<Option<tokio::task::JoinHandle<()>>>,
}

impl Connection {
    pub fn provider_id(&self) -> &str {
        &self.params.provider_id
    }
    pub fn mux(&self) -> &TunnelMux {
        &self.mux
    }
    pub fn send_text(&self, text: String) -> Result<(), SocketClosed> {
        self.tx.send(SocketCommand::Frame(OutFrame::Text(text))).map_err(|_| SocketClosed)
    }
    pub(crate) fn send_close(&self, code: u16, reason: &'static str) {
        let _ = self.tx.send(SocketCommand::Close { code, reason });
    }
    fn cancel_expiry(&self) {
        if let Some(timer) = self.expiry_timer.lock().expect("tunnel lock").take() {
            timer.abort();
        }
    }
}

struct RegistryInner {
    connections: Mutex<HashMap<String, Arc<Connection>>>,
    /// Woken on every connect, for requests waiting out the startup grace.
    connected: tokio::sync::Notify,
    /// Requests may wait for a socket until this instant.
    grace_until: tokio::time::Instant,
    /// Set once the server is shutting down: no socket is kept from then on.
    draining: AtomicBool,
    /// The providers the drain closed: their CLIs are on their way to the next process.
    drained: Mutex<HashSet<String>>,
    models: Option<Arc<dyn ModelsSink>>,
    observer: Option<Arc<dyn ConnectObserver>>,
    first_res_timeout: Duration,
}

/// One live connection per `cli_providers.id`. Clone freely — every clone shares the same state.
#[derive(Clone)]
pub struct TunnelRegistry {
    inner: Arc<RegistryInner>,
}

impl Default for TunnelRegistry {
    fn default() -> Self {
        Self::new()
    }
}

impl TunnelRegistry {
    pub fn new() -> Self {
        Self {
            inner: Arc::new(RegistryInner {
                connections: Mutex::new(HashMap::new()),
                connected: tokio::sync::Notify::new(),
                grace_until: tokio::time::Instant::now(),
                draining: AtomicBool::new(false),
                drained: Mutex::new(HashSet::new()),
                models: None,
                observer: None,
                first_res_timeout: Duration::from_millis(FIRST_RES_TIMEOUT_MS),
            }),
        }
    }

    /// The db layer plugs its catalog write in here (docs/cli.md § Model catalog).
    pub fn with_models_sink(mut self, sink: Arc<dyn ModelsSink>) -> Self {
        Arc::get_mut(&mut self.inner).expect("registry not shared yet").models = Some(sink);
        self
    }

    /// A process that starts with this registry waits up to `grace` for a CLI before
    /// calling its provider offline. Without it an absent socket faults at once.
    pub fn with_startup_grace(mut self, grace: Duration) -> Self {
        Arc::get_mut(&mut self.inner).expect("registry not shared yet").grace_until = tokio::time::Instant::now() + grace;
        self
    }

    /// The db layer plugs the reconnect bench clear in here.
    pub fn with_connect_observer(mut self, observer: Arc<dyn ConnectObserver>) -> Self {
        Arc::get_mut(&mut self.inner).expect("registry not shared yet").observer = Some(observer);
        self
    }

    /// Shorter first-`res` deadline for tests; production keeps the documented 120 s.
    #[cfg(test)]
    pub fn with_first_res_timeout(mut self, timeout: Duration) -> Self {
        Arc::get_mut(&mut self.inner).expect("registry not shared yet").first_res_timeout = timeout;
        self
    }

    /// Accepts a socket for `params.provider_id`, replacing any live one with
    /// close `4001 replaced`, and returns the connection plus the receiver the
    /// socket writer drains. The `hello` frame is already queued on it.
    pub fn connect(&self, params: ConnectParams) -> (Arc<Connection>, CommandReceiver) {
        let (tx, rx) = tokio::sync::mpsc::unbounded_channel();
        let hook: Option<Arc<dyn ModelsReportHook>> = self.inner.models.clone().map(|sink| {
            Arc::new(ProviderModelsHook { sink, provider_id: params.provider_id.clone() }) as Arc<dyn ModelsReportHook>
        });
        let mux = TunnelMux::with_options(
            Arc::new(ChannelSocket { tx: tx.clone() }),
            hook,
            self.inner.first_res_timeout,
        );
        let connection = Arc::new(Connection {
            params: params.clone(),
            mux,
            tx,
            expiry_timer: Mutex::new(None),
        });

        // One live socket: a second successful connect replaces the first —
        // laptop-resume reconnects are self-healing instead of "address in use".
        let replaced = {
            let mut guard = self.inner.connections.lock().expect("tunnel lock");
            guard.insert(params.provider_id.clone(), connection.clone())
        };
        self.inner.connected.notify_waiters();
        if let Some(old) = replaced {
            old.cancel_expiry();
            old.mux.abort_all(TunnelFaultReason::Replaced);
            old.send_close(CLOSE_REPLACED, "replaced");
        }

        // The only scheduled work: revocation reaches a live socket at
        // access-token expiry.
        let delay = Duration::from_millis(params.token_exp_ms.saturating_sub(crate::app::now_ms()).max(0) as u64);
        let registry = self.clone();
        let expiring = connection.clone();
        let timer = tokio::spawn(async move {
            tokio::time::sleep(delay).await;
            // The CLI treats 4003 as "refresh, then reconnect".
            registry.close_connection(&expiring, CLOSE_TOKEN_EXPIRED, "token_expired");
        });
        *connection.expiry_timer.lock().expect("tunnel lock") = Some(timer);

        let _ = connection.send_text(encode_control_frame(&ControlFrame::Hello {
            proto: TUNNEL_PROTO,
            slug: params.slug.clone(),
        }));

        // An upgrade that finished after the drain began is told the same as the rest.
        if self.inner.draining.load(Ordering::SeqCst) {
            self.inner.drained.lock().expect("tunnel lock").insert(params.provider_id.clone());
            self.close_connection(&connection, CLOSE_SERVICE_RESTART, "service_restart");
        }

        // Reconnect clears the bench: opening the laptop restores service on the
        // next request, no operator action (docs/cli.md § Failover semantics).
        if let Some(observer) = self.inner.observer.clone() {
            tokio::spawn(async move {
                observer.on_connect(&params.user_id, &params.slug, &params.provider_id).await;
            });
        }

        (connection, rx)
    }

    /// The socket ended (close or error): every open request faults `offline`.
    pub fn disconnect(&self, connection: &Arc<Connection>) {
        self.take_if_current(connection);
        connection.cancel_expiry();
        connection.mux.abort_all(TunnelFaultReason::Offline);
    }

    /// The models-report write failed: close retryably so the reconnect
    /// re-reports from a clean slate (docs/cli.md § Model catalog).
    pub fn close_retryable(&self, connection: &Arc<Connection>) {
        self.close_connection(connection, CLOSE_RETRY, "models_persist_failed");
    }

    /// Closes the live socket for a provider, if any (provider deletion).
    pub fn close(&self, provider_id: &str) {
        let connection = { self.inner.connections.lock().expect("tunnel lock").get(provider_id).cloned() };
        if let Some(connection) = connection {
            self.close_connection(&connection, 1000, "closed");
        }
    }

    fn close_connection(&self, connection: &Arc<Connection>, code: u16, reason: &'static str) {
        self.take_if_current(connection);
        connection.cancel_expiry();
        connection.mux.abort_all(match code {
            // Token expiry is a revocation, not a takeover: open requests see `offline`.
            CLOSE_TOKEN_EXPIRED => TunnelFaultReason::Offline,
            CLOSE_SERVICE_RESTART => TunnelFaultReason::Restarting,
            _ => TunnelFaultReason::Replaced,
        });
        connection.send_close(code, reason);
    }

    /// Server shutdown (docs/cli.md § The tunnel registry, "Server restarts"): closes
    /// every socket `1012 service_restart` so its CLI reconnects at once. An idle socket
    /// closes now, a busy one when its last request finishes, and one still busy at
    /// `deadline` faults what is open `restarting`. From the start no new request is
    /// opened (see [`Self::proxy`]), and a socket that connects is closed at once.
    /// Returns once the close frames are written, or `DRAIN_FLUSH` later.
    pub async fn drain(&self, deadline: Duration) {
        {
            // Under the connections lock, so no connect slips between the flag and the list.
            let connections = self.inner.connections.lock().expect("tunnel lock");
            self.inner.draining.store(true, Ordering::SeqCst);
            self.inner.drained.lock().expect("tunnel lock").extend(connections.keys().cloned());
        }
        // A request waiting out the startup grace stops waiting: no socket will be kept.
        self.inner.connected.notify_waiters();
        let deadline = tokio::time::Instant::now() + deadline;
        let mut closed = Vec::new();
        loop {
            let live: Vec<Arc<Connection>> =
                self.inner.connections.lock().expect("tunnel lock").values().cloned().collect();
            if live.is_empty() {
                break;
            }
            let past_deadline = tokio::time::Instant::now() >= deadline;
            for connection in live {
                if past_deadline || connection.mux.inflight_count() == 0 {
                    self.close_connection(&connection, CLOSE_SERVICE_RESTART, "service_restart");
                    closed.push(connection);
                }
            }
            tokio::time::sleep(DRAIN_POLL).await;
        }
        // The writer drops its receiver once the close frame is out (`ws.rs`).
        let written = futures::future::join_all(closed.iter().map(|connection| connection.tx.closed()));
        let _ = tokio::time::timeout(DRAIN_FLUSH, written).await;
    }

    /// Removes the connection only when it is still the live one, so a replaced
    /// socket's late close cannot evict its successor.
    fn take_if_current(&self, connection: &Arc<Connection>) {
        let mut guard = self.inner.connections.lock().expect("tunnel lock");
        let current = guard.get(connection.provider_id());
        if current.is_some_and(|live| Arc::ptr_eq(live, connection)) {
            guard.remove(connection.provider_id());
        }
    }

    pub fn is_connected(&self, provider_id: &str) -> bool {
        self.inner.connections.lock().expect("tunnel lock").contains_key(provider_id)
    }

    /// Proxies one client request down the provider's tunnel. `Ok` is the local
    /// server's answer marked `x-tunnel-upstream: 1`; `Err` is a tunnel fault
    /// (502 `x-tunnel-fault: …`) — the tri-state guard of docs/cli.md.
    pub async fn proxy(
        &self,
        provider_id: &str,
        method: &Method,
        path: &str,
        headers: &HeaderMap,
        body: Option<ByteStream>,
    ) -> Result<UpstreamResponse, TunnelFault> {
        let connection = self.live_connection(provider_id).await;
        // Shutting down: a busy socket finishes only the work it already had, so nothing
        // new is cut at the deadline. A provider the drain closed is on its way to the next
        // process (`restarting`: no bench, no failover); one with no CLI before the
        // shutdown stays `offline`, as it was.
        if self.inner.draining.load(Ordering::SeqCst) {
            let drained = self.inner.drained.lock().expect("tunnel lock").contains(provider_id);
            return Err(TunnelFault::new(if drained { TunnelFaultReason::Restarting } else { TunnelFaultReason::Offline }));
        }
        let Some(connection) = connection else {
            return Err(TunnelFault::new(TunnelFaultReason::Offline));
        };
        if !is_allowed_path(connection.params.format, path) {
            return Err(TunnelFault::new(TunnelFaultReason::Protocol));
        }
        let forwarded = FORWARDED_REQUEST_HEADERS
            .iter()
            .filter_map(|name| {
                headers.get(*name).and_then(|v| v.to_str().ok()).map(|v| ((*name).to_string(), v.to_string()))
            })
            .collect();
        connection
            .mux
            .open_request(OpenRequest { method: method.as_str().to_string(), path: path.to_string(), headers: forwarded, body })
            .await
    }

    /// The provider's socket. Within the startup grace an absent one is waited for,
    /// since its CLI is most likely reconnecting after this process started. `None`
    /// at once while draining.
    async fn live_connection(&self, provider_id: &str) -> Option<Arc<Connection>> {
        loop {
            // Registered before the checks, so a connect or a drain in between still wakes it.
            let connected = self.inner.connected.notified();
            if self.inner.draining.load(Ordering::SeqCst) {
                return None;
            }
            if let Some(connection) = self.inner.connections.lock().expect("tunnel lock").get(provider_id).cloned() {
                return Some(connection);
            }
            if tokio::time::Instant::now() >= self.inner.grace_until {
                return None;
            }
            let _ = tokio::time::timeout_at(self.inner.grace_until, connected).await;
        }
    }

    /// The transport the CLI provider adapter injects in place of the network:
    /// the custom adapters build `${base_url}<suffix>` over an empty base, so the
    /// request URL is already the bare allowlisted suffix. Faults come back as the
    /// 502 marker response, never as a transport error.
    pub fn transport(&self, provider_id: &str) -> Arc<dyn UpstreamTransport> {
        Arc::new(AgentTransport { registry: self.clone(), provider_id: provider_id.to_string() })
    }
}

struct ProviderModelsHook {
    sink: Arc<dyn ModelsSink>,
    provider_id: String,
}

#[async_trait]
impl ModelsReportHook for ProviderModelsHook {
    async fn on_models_report(&self, models: Vec<String>) -> anyhow::Result<()> {
        self.sink.persist_models(&self.provider_id, models).await
    }
}

struct AgentTransport {
    registry: TunnelRegistry,
    provider_id: String,
}

/// The path that goes on the wire: the bare suffix the CLI joins onto its one
/// configured target base, query string and any absolute prefix removed.
fn wire_path(url: &str) -> String {
    let without_query = url.split(['?', '#']).next().unwrap_or(url);
    match without_query.find("://") {
        None => without_query.to_string(),
        Some(scheme_end) => match without_query[scheme_end + 3..].find('/') {
            Some(slash) => without_query[scheme_end + 3 + slash..].to_string(),
            None => "/".to_string(),
        },
    }
}

#[async_trait]
impl UpstreamTransport for AgentTransport {
    async fn send(&self, req: UpstreamRequest) -> Result<UpstreamResponse, TransportError> {
        // Auth headers are stripped: the placeholder credential means nothing,
        // and the CLI injects the local server's own key on its side.
        let mut headers = req.headers;
        headers.remove(http::header::AUTHORIZATION);
        headers.remove("x-api-key");
        let body: Option<ByteStream> = req
            .body
            .filter(|b| !b.is_empty())
            .map(|bytes| Box::pin(futures::stream::once(async move { Ok(bytes) })) as ByteStream);
        let result = self
            .registry
            .proxy(&self.provider_id, &req.method, &wire_path(&req.url), &headers, body)
            .await;
        Ok(match result {
            Ok(response) => response,
            Err(fault) => agent_fault_response(fault.reason),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use bytes::Bytes;
    use crate::tunnel::mux::{MuxMessage, TUNNEL_FAULT_HEADER, TUNNEL_UPSTREAM_HEADER};
    use crate::tunnel::protocol::{encode_binary_frame, BODY_KIND_RESPONSE};
    use serde_json::{json, Value};

    struct Sink {
        reports: Mutex<Vec<(String, Vec<String>)>>,
    }

    #[async_trait]
    impl ModelsSink for Sink {
        async fn persist_models(&self, provider_id: &str, models: Vec<String>) -> anyhow::Result<()> {
            self.reports.lock().unwrap().push((provider_id.to_string(), models));
            Ok(())
        }
    }

    struct Observer {
        seen: Mutex<Vec<(String, String, String)>>,
    }

    #[async_trait]
    impl ConnectObserver for Observer {
        async fn on_connect(&self, user_id: &str, slug: &str, provider_id: &str) {
            self.seen.lock().unwrap().push((user_id.to_string(), slug.to_string(), provider_id.to_string()));
        }
    }

    fn params(provider_id: &str, exp_in_ms: i64) -> ConnectParams {
        ConnectParams {
            user_id: "user_1".into(),
            provider_id: provider_id.into(),
            slug: "my-mac".into(),
            format: CliProviderFormat::OpenAI,
            token_exp_ms: crate::app::now_ms() + exp_in_ms,
        }
    }

    fn drain(rx: &mut CommandReceiver) -> Vec<SocketCommand> {
        let mut out = Vec::new();
        while let Ok(cmd) = rx.try_recv() {
            out.push(cmd);
        }
        out
    }

    fn controls(commands: &[SocketCommand], t: &str) -> Vec<Value> {
        commands
            .iter()
            .filter_map(|c| match c {
                SocketCommand::Frame(OutFrame::Text(text)) => serde_json::from_str::<Value>(text).ok(),
                _ => None,
            })
            .filter(|v| v.get("t").and_then(Value::as_str) == Some(t))
            .collect()
    }

    fn closes(commands: &[SocketCommand]) -> Vec<(u16, &'static str)> {
        commands
            .iter()
            .filter_map(|c| match c {
                SocketCommand::Close { code, reason } => Some((*code, *reason)),
                _ => None,
            })
            .collect()
    }

    #[tokio::test]
    async fn connect_registers_the_socket_and_disconnect_removes_it() {
        let registry = TunnelRegistry::new();
        assert!(!registry.is_connected("p1"));
        let (conn, _rx) = registry.connect(params("p1", 60_000));
        assert!(registry.is_connected("p1"));
        registry.disconnect(&conn);
        assert!(!registry.is_connected("p1"));
    }

    #[tokio::test]
    async fn a_second_connect_replaces_the_first_with_4001() {
        let registry = TunnelRegistry::new();
        let (first, mut first_rx) = registry.connect(params("p1", 60_000));
        let pending = {
            let conn = first.clone();
            tokio::spawn(async move {
                conn.mux()
                    .open_request(OpenRequest {
                        method: "POST".into(),
                        path: "/chat/completions".into(),
                        headers: Default::default(),
                        body: None,
                    })
                    .await
                    .err()
                    .map(|f| f.reason)
            })
        };
        tokio::time::sleep(Duration::from_millis(10)).await;

        let (_second, mut second_rx) = registry.connect(params("p1", 60_000));
        assert_eq!(closes(&drain(&mut first_rx)), vec![(CLOSE_REPLACED, "replaced")]);
        assert_eq!(pending.await.unwrap(), Some(TunnelFaultReason::Replaced));
        assert_eq!(controls(&drain(&mut second_rx), "hello").len(), 1);
        // The replaced socket's late close must not evict its successor.
        registry.disconnect(&first);
        assert!(registry.is_connected("p1"));
    }

    #[tokio::test]
    async fn a_models_report_reaches_the_sink_with_its_provider_id() {
        let sink = Arc::new(Sink { reports: Mutex::new(Vec::new()) });
        let registry = TunnelRegistry::new().with_models_sink(sink.clone());
        let (conn, _rx) = registry.connect(params("p1", 60_000));
        conn.mux().handle_message(MuxMessage::Text(json!({"t":"models","models":["llama3"]}).to_string())).await;
        assert_eq!(sink.reports.lock().unwrap().clone(), vec![("p1".to_string(), vec!["llama3".to_string()])]);
    }

    #[tokio::test]
    async fn a_connect_notifies_the_observer_so_the_bench_clears() {
        let observer = Arc::new(Observer { seen: Mutex::new(Vec::new()) });
        let registry = TunnelRegistry::new().with_connect_observer(observer.clone());
        let (_conn, _rx) = registry.connect(params("p1", 60_000));
        tokio::time::sleep(Duration::from_millis(20)).await;
        assert_eq!(
            observer.seen.lock().unwrap().clone(),
            vec![("user_1".to_string(), "my-mac".to_string(), "p1".to_string())]
        );
    }

    #[tokio::test]
    async fn proxy_refuses_a_path_outside_the_formats_allowlist() {
        let registry = TunnelRegistry::new();
        let (_conn, _rx) = registry.connect(params("p1", 60_000));
        let fault = registry
            .proxy("p1", &Method::POST, "/v1/messages", &HeaderMap::new(), None)
            .await
            .err()
            .map(|f| f.reason);
        assert_eq!(fault, Some(TunnelFaultReason::Protocol));
    }

    #[tokio::test]
    async fn proxy_forwards_only_the_reduced_headers_and_streams_the_answer() {
        let registry = TunnelRegistry::new();
        let (conn, mut rx) = registry.connect(params("p1", 60_000));
        let mut headers = HeaderMap::new();
        headers.insert(http::header::CONTENT_TYPE, http::HeaderValue::from_static("application/json"));
        headers.insert(http::header::AUTHORIZATION, http::HeaderValue::from_static("Bearer secret"));
        headers.insert("anthropic-version", http::HeaderValue::from_static("2023-06-01"));
        headers.insert("x-forwarded-for", http::HeaderValue::from_static("1.2.3.4"));

        let proxying = {
            let registry = registry.clone();
            tokio::spawn(async move {
                registry
                    .proxy("p1", &Method::POST, "/chat/completions", &headers, None)
                    .await
                    .ok()
            })
        };
        tokio::time::sleep(Duration::from_millis(20)).await;
        let sent = drain(&mut rx);
        let req = &controls(&sent, "req")[0];
        assert_eq!(req["method"], "POST");
        assert_eq!(req["path"], "/chat/completions");
        assert_eq!(req["headers"], json!({"anthropic-version":"2023-06-01","content-type":"application/json"}));
        assert_eq!(controls(&sent, "req_end").len(), 1);

        conn.mux()
            .handle_message(MuxMessage::Text(
                json!({"t":"res","id":1,"status":200,"headers":{"content-type":"application/json"}}).to_string(),
            ))
            .await;
        conn.mux()
            .handle_message(MuxMessage::Binary(Bytes::from(encode_binary_frame(1, BODY_KIND_RESPONSE, b"{\"ok\":true}"))))
            .await;
        conn.mux().handle_message(MuxMessage::Text(json!({"t":"res_end","id":1}).to_string())).await;

        let response = proxying.await.unwrap().expect("a response");
        assert_eq!(response.status, http::StatusCode::OK);
        assert_eq!(response.headers.get(TUNNEL_UPSTREAM_HEADER).unwrap(), "1");
        assert_eq!(response.json_value().await.unwrap(), json!({"ok":true}));
    }

    #[tokio::test]
    async fn the_injected_transport_answers_faults_as_the_502_marker_response() {
        let registry = TunnelRegistry::new();
        let transport = registry.transport("p1");
        let response = transport
            .send(UpstreamRequest::post("/chat/completions").json(&json!({"model":"llama3"})))
            .await
            .expect("the agent transport never errors");
        assert_eq!(response.status, http::StatusCode::BAD_GATEWAY);
        assert_eq!(response.headers.get(TUNNEL_FAULT_HEADER).unwrap(), "offline");
        assert_eq!(response.json_value().await.unwrap(), json!({"error":{"type":"agent_fault","reason":"offline"}}));
    }

    #[tokio::test]
    async fn the_injected_transport_strips_auth_and_sends_the_body_down_the_tunnel() {
        let registry = TunnelRegistry::new();
        let (conn, mut rx) = registry.connect(params("p1", 60_000));
        let transport = registry.transport("p1");
        let sending = tokio::spawn(async move {
            transport
                .send(
                    UpstreamRequest::post("/chat/completions")
                        .json(&json!({"model":"llama3"}))
                        .header("authorization", "Bearer placeholder")
                        .header("x-api-key", "placeholder"),
                )
                .await
                .map(|r| r.status)
        });
        tokio::time::sleep(Duration::from_millis(20)).await;
        let sent = drain(&mut rx);
        let req = &controls(&sent, "req")[0];
        assert_eq!(req["headers"], json!({"content-type":"application/json"}));
        let bodies: Vec<Vec<u8>> = sent
            .iter()
            .filter_map(|c| match c {
                SocketCommand::Frame(OutFrame::Binary(data)) => Some(data[5..].to_vec()),
                _ => None,
            })
            .collect();
        assert_eq!(bodies, vec![br#"{"model":"llama3"}"#.to_vec()]);

        conn.mux()
            .handle_message(MuxMessage::Text(json!({"t":"res_err","id":1,"reason":"connect_refused"}).to_string()))
            .await;
        assert_eq!(sending.await.unwrap().unwrap(), http::StatusCode::BAD_GATEWAY);
    }

    #[tokio::test]
    async fn close_ends_the_socket_for_a_deleted_provider() {
        let registry = TunnelRegistry::new();
        let (_conn, mut rx) = registry.connect(params("p1", 60_000));
        registry.close("p1");
        assert_eq!(closes(&drain(&mut rx)), vec![(1000, "closed")]);
        assert!(!registry.is_connected("p1"));
    }

    /// Plays the socket writer: takes commands until the close, then drops the receiver
    /// as `ws.rs` does once the close frame is out.
    async fn write_until_close(mut rx: CommandReceiver) -> Vec<SocketCommand> {
        let mut written = Vec::new();
        while let Some(command) = rx.recv().await {
            let close = matches!(command, SocketCommand::Close { .. });
            written.push(command);
            if close {
                break;
            }
        }
        written
    }

    fn open(registry: &TunnelRegistry) -> tokio::task::JoinHandle<Result<UpstreamResponse, TunnelFault>> {
        let registry = registry.clone();
        tokio::spawn(async move { registry.proxy("p1", &Method::POST, "/chat/completions", &HeaderMap::new(), None).await })
    }

    #[tokio::test]
    async fn drain_closes_an_idle_socket_with_1012_and_returns_once_the_close_is_written() {
        let registry = TunnelRegistry::new();
        let (_conn, rx) = registry.connect(params("p1", 60_000));
        let draining = tokio::spawn({
            let registry = registry.clone();
            async move { registry.drain(Duration::from_secs(8)).await }
        });
        let written = write_until_close(rx).await;
        assert_eq!(closes(&written), vec![(CLOSE_SERVICE_RESTART, "service_restart")]);
        assert!(!registry.is_connected("p1"));
        // Well inside the 1 s flush bound: the drain saw the writer finish.
        tokio::time::timeout(Duration::from_millis(500), draining).await.expect("drain returns").unwrap();
    }

    #[tokio::test]
    async fn drain_lets_an_open_request_finish_before_closing() {
        let registry = TunnelRegistry::new();
        let (conn, mut rx) = registry.connect(params("p1", 60_000));
        let proxying = open(&registry);
        tokio::time::sleep(Duration::from_millis(20)).await;
        let draining = tokio::spawn({
            let registry = registry.clone();
            async move { registry.drain(Duration::from_secs(8)).await }
        });

        tokio::time::sleep(Duration::from_millis(300)).await;
        assert!(closes(&drain(&mut rx)).is_empty(), "a busy socket stays open");
        conn.mux()
            .handle_message(MuxMessage::Text(json!({"t":"res","id":1,"status":200,"headers":{}}).to_string()))
            .await;
        conn.mux().handle_message(MuxMessage::Text(json!({"t":"res_end","id":1}).to_string())).await;
        assert_eq!(proxying.await.unwrap().expect("the request finished").status, http::StatusCode::OK);

        let written = write_until_close(rx).await;
        assert_eq!(closes(&written), vec![(CLOSE_SERVICE_RESTART, "service_restart")]);
        tokio::time::timeout(Duration::from_millis(500), draining).await.expect("drain returns").unwrap();
    }

    #[tokio::test]
    async fn drain_cuts_what_is_still_open_at_the_deadline_as_restarting() {
        let registry = TunnelRegistry::new();
        let (_conn, rx) = registry.connect(params("p1", 60_000));
        let proxying = open(&registry);
        tokio::time::sleep(Duration::from_millis(20)).await;
        let draining = tokio::spawn({
            let registry = registry.clone();
            async move { registry.drain(Duration::from_millis(200)).await }
        });
        // Restarting, not offline: the CLI is coming straight back, so nothing is benched.
        assert_eq!(proxying.await.unwrap().err().map(|f| f.reason), Some(TunnelFaultReason::Restarting));
        assert_eq!(closes(&write_until_close(rx).await), vec![(CLOSE_SERVICE_RESTART, "service_restart")]);
        draining.await.unwrap();
    }

    #[tokio::test]
    async fn once_draining_a_busy_socket_takes_no_new_request() {
        let registry = TunnelRegistry::new();
        let (_conn, mut rx) = registry.connect(params("p1", 60_000));
        let first = open(&registry);
        tokio::time::sleep(Duration::from_millis(20)).await;
        let draining = tokio::spawn({
            let registry = registry.clone();
            async move { registry.drain(Duration::from_millis(300)).await }
        });
        tokio::time::sleep(Duration::from_millis(20)).await;
        assert!(registry.is_connected("p1"), "still busy with the first request");
        // A second request is refused up front rather than started and cut at the deadline.
        assert_eq!(open(&registry).await.unwrap().err().map(|f| f.reason), Some(TunnelFaultReason::Restarting));
        assert_eq!(controls(&drain(&mut rx), "req").len(), 1);
        assert_eq!(first.await.unwrap().err().map(|f| f.reason), Some(TunnelFaultReason::Restarting));
        draining.await.unwrap();
    }

    #[tokio::test]
    async fn once_draining_a_drained_provider_is_restarting_and_a_late_connect_is_closed() {
        let registry = TunnelRegistry::new();
        let (_conn, rx) = registry.connect(params("p1", 60_000));
        let draining = tokio::spawn({
            let registry = registry.clone();
            async move { registry.drain(Duration::from_secs(8)).await }
        });
        write_until_close(rx).await;
        // Not `offline`: that would bench the provider in the database for the next process.
        assert_eq!(open(&registry).await.unwrap().err().map(|f| f.reason), Some(TunnelFaultReason::Restarting));
        // A provider whose CLI was gone before the shutdown stays offline, failover and all.
        let never = {
            let registry = registry.clone();
            tokio::spawn(async move { registry.proxy("p3", &Method::POST, "/chat/completions", &HeaderMap::new(), None).await })
        };
        assert_eq!(never.await.unwrap().err().map(|f| f.reason), Some(TunnelFaultReason::Offline));

        let (_late, mut late_rx) = registry.connect(params("p2", 60_000));
        let sent = drain(&mut late_rx);
        assert_eq!(controls(&sent, "hello").len(), 1);
        assert_eq!(closes(&sent), vec![(CLOSE_SERVICE_RESTART, "service_restart")]);
        assert!(!registry.is_connected("p2"));
        draining.await.unwrap();
    }

    #[tokio::test]
    async fn a_request_in_the_startup_grace_waits_for_its_cli_to_connect() {
        let registry = TunnelRegistry::new().with_startup_grace(Duration::from_secs(5));
        let proxying = open(&registry);
        tokio::time::sleep(Duration::from_millis(100)).await;
        assert!(!proxying.is_finished(), "no offline fault while the CLI may be reconnecting");

        let (conn, mut rx) = registry.connect(params("p1", 60_000));
        tokio::time::sleep(Duration::from_millis(20)).await;
        assert_eq!(controls(&drain(&mut rx), "req").len(), 1);
        conn.mux()
            .handle_message(MuxMessage::Text(json!({"t":"res","id":1,"status":200,"headers":{}}).to_string()))
            .await;
        assert_eq!(proxying.await.unwrap().expect("served once connected").status, http::StatusCode::OK);
    }

    #[tokio::test]
    async fn the_startup_grace_ends_in_an_offline_fault_and_then_faults_at_once() {
        let registry = TunnelRegistry::new().with_startup_grace(Duration::from_millis(200));
        let waited = open(&registry);
        assert_eq!(
            tokio::time::timeout(Duration::from_secs(2), waited).await.unwrap().unwrap().err().map(|f| f.reason),
            Some(TunnelFaultReason::Offline)
        );
        let started = tokio::time::Instant::now();
        assert_eq!(open(&registry).await.unwrap().err().map(|f| f.reason), Some(TunnelFaultReason::Offline));
        assert!(started.elapsed() < Duration::from_millis(100));
    }

    #[tokio::test]
    async fn a_shutdown_in_the_startup_grace_ends_the_wait_without_a_restarting_fault() {
        let registry = TunnelRegistry::new().with_startup_grace(Duration::from_secs(5));
        let waiting = open(&registry);
        tokio::time::sleep(Duration::from_millis(20)).await;
        registry.drain(Duration::from_millis(10)).await;
        // The provider had no socket when the shutdown came: `offline`, at once, as after
        // the grace, rather than a wait that ends on a socket being closed.
        let fault = tokio::time::timeout(Duration::from_secs(1), waiting).await.expect("not held to the grace");
        assert_eq!(fault.unwrap().err().map(|f| f.reason), Some(TunnelFaultReason::Offline));
    }

    #[test]
    fn wire_paths_are_bare_suffixes() {
        assert_eq!(wire_path("/chat/completions"), "/chat/completions");
        assert_eq!(wire_path("/models?limit=1"), "/models");
        assert_eq!(wire_path("https://agent-tunnel/v1/messages"), "/v1/messages");
        assert_eq!(wire_path("https://agent-tunnel"), "/");
    }
}
