//! The advisor tool off `claude-code` (docs/api.md § "Advisor tool").
//!
//! Anthropic runs `advisor_20260301` on its own servers, and no other upstream can. For those,
//! this module rewrites the request so the executor sees an ordinary client tool, consults the
//! advisor model through the `/anthropic/v1/messages` route itself when the executor calls it,
//! and sends the executor's turn on with the advice, so the client receives one Anthropic
//! message, as it would from Anthropic.
//!
//! Every upstream request goes back through the route (`RouteCall`), so routing, failover,
//! pool extensions and request logs are the route's own, one row per upstream request.

use std::collections::{BTreeMap, HashSet};
use std::io;
use std::time::Duration;

use axum::body::Body;
use axum::response::Response;
use bytes::Bytes;
use futures::future::BoxFuture;
use futures::{Stream, StreamExt};
use http::{header, HeaderMap, HeaderValue};
use serde_json::{json, Map, Value};
use tokio::time::Instant;

use crate::AppState;
use crate::convert::backpressure::{backpressured_byte_stream, Emitter};
use crate::convert::sse_lines::{read_sse_lines_default, SseLines};
use crate::extensions::ApiKeyIdentity;
use crate::proxy::dispatch::{body_stream, is_event_stream, safe_response_text};
use crate::proxy::sse::DEFAULT_KEEPALIVE_INTERVAL;
use crate::upstream::transport::ByteStream;

/// The advisor tool versions this module runs.
const ADVISOR_TOOL_TYPES: [&str; 1] = ["advisor_20260301"];
/// The beta token that announces the tool; no upstream past this module needs it.
const ADVISOR_BETA: &str = "advisor-tool-2026-03-01";
/// What the client names the tool when the request no longer declares it.
const DEFAULT_ADVISOR_NAME: &str = "advisor";
/// The proxy's own ceiling on consultations per client request, under any `max_uses`: each one
/// is a paid request carrying the whole transcript.
const MAX_CONSULTATIONS: u64 = 5;
/// Executor rounds per client request, past which the turn ends as it stands.
const MAX_ROUNDS: u64 = MAX_CONSULTATIONS + 2;
const DEFAULT_ADVISOR_MAX_TOKENS: u64 = 16_000;
const CONSULTATION_TIMEOUT: Duration = Duration::from_secs(300);
const KEEPALIVE_COMMENT: Bytes = Bytes::from_static(b": keepalive\n\n");
/// How much of a pending client tool call's input the consultation shows.
const MAX_PLANNED_CALL_BYTES: usize = 2048;

const ADVISOR_TOOL_DESCRIPTION: &str = "Consult a stronger advisor model. It reads this whole conversation, \
including your work so far, and returns guidance. Takes no arguments. Call it before committing to an approach, \
when stuck, and before declaring the task done.";

const REDACTED_ADVICE_NOTE: &str = "The advisor's earlier advice is encrypted and cannot be shown here.";

const ADVISOR_INSTRUCTION: &str = "You are the advisor to the assistant in the conversation above (the executor). \
The executor has paused to consult you. Review the whole conversation, including its latest work, and give it \
concise, concrete guidance for what to do next: mistakes, missing checks, risky assumptions, or a better approach. \
Address the executor directly. Do not call tools and do not do the task yourself; reply with your advice only.";

/// One request through the `/anthropic/v1/messages` route with advisor handling off.
pub type RouteCall = fn(AppState, ApiKeyIdentity, Option<String>, HeaderMap, Map<String, Value>) -> BoxFuture<'static, Response>;

/// Who is asking and where: every request this module makes goes out as the client's own.
#[derive(Clone)]
pub struct AdvisorContext {
    cx: AppState,
    id: ApiKeyIdentity,
    slug: Option<String>,
    headers: HeaderMap,
    call: RouteCall,
}

impl AdvisorContext {
    pub fn new(cx: AppState, id: ApiKeyIdentity, slug: Option<String>, headers: HeaderMap, call: RouteCall) -> Self {
        Self { cx, id, slug, headers: without_advisor_beta(&headers), call }
    }

    async fn send(&self, body: Map<String, Value>) -> Response {
        (self.call)(self.cx.clone(), self.id.clone(), self.slug.clone(), self.headers.clone(), body).await
    }
}

/// The advisor tool as the client declared it.
#[derive(Debug, Clone, PartialEq)]
pub struct AdvisorTool {
    pub name: String,
    pub model: String,
    pub max_uses: Option<u64>,
    pub max_tokens: Option<u64>,
}

impl AdvisorTool {
    fn consultation_limit(&self) -> u64 {
        self.max_uses.map_or(MAX_CONSULTATIONS, |uses| uses.min(MAX_CONSULTATIONS))
    }
}

fn is_advisor_tool(tool: &Map<String, Value>) -> bool {
    tool.get("type").and_then(Value::as_str).is_some_and(|kind| ADVISOR_TOOL_TYPES.contains(&kind))
}

fn block_type(block: &Value) -> Option<&str> {
    block.get("type").and_then(Value::as_str)
}

fn str_field<'a>(value: &'a Value, key: &str) -> Option<&'a str> {
    value.get(key).and_then(Value::as_str)
}

pub fn declared_tool(body: &Map<String, Value>) -> Option<AdvisorTool> {
    let tool = body.get("tools")?.as_array()?.iter().filter_map(Value::as_object).find(|tool| is_advisor_tool(tool))?;
    Some(AdvisorTool {
        name: tool
            .get("name")
            .and_then(Value::as_str)
            .filter(|name| !name.is_empty())
            .unwrap_or(DEFAULT_ADVISOR_NAME)
            .to_string(),
        model: tool.get("model").and_then(Value::as_str).unwrap_or_default().to_string(),
        max_uses: tool.get("max_uses").and_then(Value::as_u64),
        max_tokens: tool.get("max_tokens").and_then(Value::as_u64),
    })
}

fn advisor_name(body: &Map<String, Value>) -> String {
    declared_tool(body).map_or_else(|| DEFAULT_ADVISOR_NAME.to_string(), |tool| tool.name)
}

fn messages(body: &Map<String, Value>) -> &[Value] {
    body.get("messages").and_then(Value::as_array).map(Vec::as_slice).unwrap_or_default()
}

fn content_blocks(message: &Value) -> &[Value] {
    message.get("content").and_then(Value::as_array).map(Vec::as_slice).unwrap_or_default()
}

/// The ids every `advisor_tool_result` in the history answers.
fn advisor_result_ids(history: &[Value]) -> HashSet<String> {
    history
        .iter()
        .flat_map(content_blocks)
        .filter(|block| block_type(block) == Some("advisor_tool_result"))
        .filter_map(|block| str_field(block, "tool_use_id").map(str::to_string))
        .collect()
}

fn is_advisor_call(block: &Value, name: &str, answered: &HashSet<String>) -> bool {
    block_type(block) == Some("server_tool_use")
        && (str_field(block, "name") == Some(name) || str_field(block, "id").is_some_and(|id| answered.contains(id)))
}

/// Whether this request needs the module: it declares the tool, or its history carries the
/// tool's blocks.
pub fn involved(body: &Map<String, Value>) -> bool {
    if declared_tool(body).is_some() {
        return true;
    }
    let history = messages(body);
    let answered = advisor_result_ids(history);
    history.iter().flat_map(content_blocks).any(|block| {
        block_type(block) == Some("advisor_tool_result") || is_advisor_call(block, DEFAULT_ADVISOR_NAME, &answered)
    })
}

/// `anthropic-beta` without the advisor's token (the header goes when nothing else is left).
pub fn without_advisor_beta(headers: &HeaderMap) -> HeaderMap {
    let mut out = headers.clone();
    let Some(value) = headers.get("anthropic-beta").and_then(|v| v.to_str().ok()) else { return out };
    let kept: Vec<&str> =
        value.split(',').map(str::trim).filter(|token| !token.is_empty() && *token != ADVISOR_BETA).collect();
    if kept.is_empty() {
        out.remove("anthropic-beta");
    } else if let Ok(joined) = HeaderValue::from_str(&kept.join(",")) {
        out.insert("anthropic-beta", joined);
    }
    out
}

/// The advisor as a client tool the executor can call.
fn advisor_client_tool(name: &str, declared: &Map<String, Value>) -> Value {
    let mut tool = Map::new();
    tool.insert("name".into(), json!(name));
    tool.insert("description".into(), json!(ADVISOR_TOOL_DESCRIPTION));
    tool.insert("input_schema".into(), json!({ "type": "object", "properties": {} }));
    if let Some(cache_control) = declared.get("cache_control") {
        tool.insert("cache_control".into(), cache_control.clone());
    }
    Value::Object(tool)
}

/// The executor request: the advisor tool as a client tool and the history in client-tool
/// shape. Nothing else in the body changes.
pub fn rewrite_request(body: &Map<String, Value>) -> Map<String, Value> {
    let name = advisor_name(body);
    let mut out = body.clone();
    if let Some(tools) = body.get("tools").and_then(Value::as_array) {
        let rewritten = tools
            .iter()
            .map(|tool| match tool.as_object() {
                Some(map) if is_advisor_tool(map) => advisor_client_tool(&name, map),
                _ => tool.clone(),
            })
            .collect();
        out.insert("tools".into(), Value::Array(rewritten));
    }
    if body.get("messages").is_some_and(Value::is_array) {
        out.insert("messages".into(), Value::Array(rewrite_history(messages(body), &name)));
    }
    out
}

/// The advice an `advisor_tool_result`'s `content` carries, as the executor reads it.
fn advice_text(content: Option<&Value>) -> String {
    let content = content.unwrap_or(&Value::Null);
    match block_type(content) {
        Some("advisor_result") => str_field(content, "text").unwrap_or_default().to_string(),
        Some("advisor_redacted_result") => REDACTED_ADVICE_NOTE.to_string(),
        Some("advisor_tool_result_error") => {
            format!("Advisor unavailable ({})", str_field(content, "error_code").unwrap_or("unavailable"))
        }
        _ => "Advisor unavailable (unavailable)".to_string(),
    }
}

fn tool_result(id: &str, text: String) -> Value {
    json!({ "type": "tool_result", "tool_use_id": id, "content": text })
}

fn unanswered(id: &str) -> Value {
    tool_result(id, "Advisor unavailable (unavailable)".to_string())
}

fn with_leading_blocks(message: &Value, leading: Vec<Value>) -> Value {
    let mut out = message.clone();
    let mut content = leading;
    match message.get("content") {
        Some(Value::String(text)) => content.push(json!({ "type": "text", "text": text })),
        Some(Value::Array(blocks)) => content.extend(blocks.iter().cloned()),
        _ => {}
    }
    if let Some(map) = out.as_object_mut() {
        map.insert("content".into(), Value::Array(content));
    }
    out
}

fn flush(out: &mut Vec<Value>, carry: &mut Vec<Value>) {
    if !carry.is_empty() {
        out.push(json!({ "role": "user", "content": std::mem::take(carry) }));
    }
}

/// The history in client-tool shape: each advisor call a `tool_use`, each result that id's
/// `tool_result` in the very next `user` message, the assistant message split where a result
/// sat in it. A message with no advisor block is kept as it came.
fn rewrite_history(history: &[Value], name: &str) -> Vec<Value> {
    let answered = advisor_result_ids(history);
    let mut out = Vec::with_capacity(history.len());
    // Results that end their assistant message, waiting for the next user message.
    let mut carry: Vec<Value> = Vec::new();
    for message in history {
        let role = str_field(message, "role");
        let blocks = content_blocks(message);
        let has_advisor_block = blocks
            .iter()
            .any(|block| block_type(block) == Some("advisor_tool_result") || is_advisor_call(block, name, &answered));
        match role {
            Some("user") if !carry.is_empty() => out.push(with_leading_blocks(message, std::mem::take(&mut carry))),
            Some("assistant") if has_advisor_block => {
                flush(&mut out, &mut carry);
                let mut current: Vec<Value> = Vec::new();
                let mut pending: Vec<String> = Vec::new();
                for (position, block) in blocks.iter().enumerate() {
                    if is_advisor_call(block, name, &answered) {
                        let id = str_field(block, "id").unwrap_or_default().to_string();
                        current.push(json!({ "type": "tool_use", "id": id, "name": name, "input": {} }));
                        pending.push(id);
                        continue;
                    }
                    if block_type(block) != Some("advisor_tool_result") {
                        current.push(block.clone());
                        continue;
                    }
                    let id = str_field(block, "tool_use_id").unwrap_or_default().to_string();
                    if !pending.contains(&id) {
                        // A result for no call in this message: nothing to answer.
                        continue;
                    }
                    let mut results = vec![tool_result(&id, advice_text(block.get("content")))];
                    results.extend(pending.drain(..).filter(|other| *other != id).map(|other| unanswered(&other)));
                    out.push(json!({ "role": "assistant", "content": std::mem::take(&mut current) }));
                    if position + 1 == blocks.len() {
                        carry.extend(results);
                    } else {
                        out.push(json!({ "role": "user", "content": results }));
                    }
                }
                if !current.is_empty() {
                    out.push(json!({ "role": "assistant", "content": current }));
                }
                carry.extend(pending.iter().map(|id| unanswered(id)));
            }
            _ => {
                flush(&mut out, &mut carry);
                out.push(message.clone());
            }
        }
    }
    flush(&mut out, &mut carry);
    out
}

/// The executor request without the advisor tool: past the consultation limit the executor
/// may not call it again.
fn without_advisor_tool(body: &mut Map<String, Value>, name: &str) {
    let Some(tools) = body.get("tools").and_then(Value::as_array) else { return };
    let kept: Vec<Value> = tools.iter().filter(|tool| str_field(tool, "name") != Some(name)).cloned().collect();
    let forced_advisor = body.get("tool_choice").and_then(|choice| str_field(choice, "name")) == Some(name);
    if kept.is_empty() {
        body.remove("tools");
        body.remove("tool_choice");
    } else {
        body.insert("tools".into(), Value::Array(kept));
        if forced_advisor {
            body.remove("tool_choice");
        }
    }
}

fn error_content(code: &str) -> Value {
    json!({ "type": "advisor_tool_result_error", "error_code": code })
}

fn error_code_for_status(status: u16) -> &'static str {
    match status {
        400 | 404 => "model_not_found",
        413 => "prompt_too_long",
        429 => "too_many_requests",
        503 | 529 => "overloaded",
        _ => "unavailable",
    }
}

fn error_code_for_event(error: &Value) -> &'static str {
    let kind = str_field(error, "type").unwrap_or_default();
    let message = str_field(error, "message").unwrap_or_default().to_ascii_lowercase();
    match kind {
        "rate_limit_error" => "too_many_requests",
        "overloaded_error" => "overloaded",
        "not_found_error" => "model_not_found",
        "request_too_large" => "prompt_too_long",
        "invalid_request_error" if message.contains("too long") => "prompt_too_long",
        _ => "unavailable",
    }
}

/// Merges neighbours of one role and drops what would leave an assistant turn empty, so a
/// history with thinking taken out stays a valid alternation.
fn normalized(history: Vec<Value>) -> Vec<Value> {
    let mut out: Vec<Value> = Vec::with_capacity(history.len());
    for message in history {
        let role = str_field(&message, "role").unwrap_or_default().to_string();
        let blocks: Vec<Value> = match message.get("content") {
            Some(Value::String(text)) => vec![json!({ "type": "text", "text": text })],
            Some(Value::Array(blocks)) => blocks.clone(),
            _ => Vec::new(),
        };
        if blocks.is_empty() {
            continue;
        }
        match out.last_mut() {
            Some(last) if str_field(last, "role") == Some(role.as_str()) => {
                if let Some(Value::Array(existing)) = last.get_mut("content") {
                    existing.extend(blocks);
                }
            }
            _ => out.push(json!({ "role": role, "content": blocks })),
        }
    }
    out
}

/// The consultation: the executor's context and this turn's work, closed by the advisor's
/// instruction. Thinking is left out, since its signatures belong to the executor's upstream.
fn consultation_body(executor: &Map<String, Value>, tool: &AdvisorTool, turn: &[Value]) -> Map<String, Value> {
    let history: Vec<Value> = messages(executor)
        .iter()
        .chain(turn)
        .map(|message| {
            if str_field(message, "role") != Some("assistant") {
                return message.clone();
            }
            let Some(blocks) = message.get("content").and_then(Value::as_array) else { return message.clone() };
            let kept: Vec<Value> = blocks
                .iter()
                .filter(|block| !matches!(block_type(block), Some("thinking" | "redacted_thinking")))
                .cloned()
                .collect();
            json!({ "role": "assistant", "content": kept })
        })
        .collect();
    let mut history = normalized(history);
    let instruction = json!({ "type": "text", "text": ADVISOR_INSTRUCTION });
    match history.last_mut() {
        Some(last) if str_field(last, "role") == Some("user") => {
            if let Some(Value::Array(blocks)) = last.get_mut("content") {
                blocks.push(instruction);
            }
        }
        _ => history.push(json!({ "role": "user", "content": [instruction] })),
    }

    let mut body = Map::new();
    body.insert("model".into(), json!(tool.model));
    body.insert("max_tokens".into(), json!(tool.max_tokens.unwrap_or(DEFAULT_ADVISOR_MAX_TOKENS)));
    body.insert("stream".into(), json!(true));
    for key in ["system", "metadata"] {
        if let Some(value) = executor.get(key) {
            body.insert(key.into(), value.clone());
        }
    }
    if let Some(tools) = executor.get("tools").filter(|tools| tools.as_array().is_some_and(|t| !t.is_empty())) {
        body.insert("tools".into(), tools.clone());
        body.insert("tool_choice".into(), json!({ "type": "none" }));
    }
    body.insert("messages".into(), Value::Array(history));
    body
}

/// One SSE event: its lines as they came, its `event:` name and its `data:` payload.
struct SseEvent {
    raw: String,
    data: Option<String>,
}

async fn next_event<S>(lines: &mut SseLines<S>) -> Option<io::Result<SseEvent>>
where
    S: Stream<Item = Result<Bytes, io::Error>> + Unpin,
{
    let mut raw = String::new();
    let mut data: Option<String> = None;
    loop {
        match lines.next().await {
            None if raw.is_empty() => return None,
            None => break,
            Some(Err(err)) => return Some(Err(err)),
            Some(Ok(line)) => {
                let line = line.strip_suffix('\r').unwrap_or(&line);
                if line.is_empty() {
                    if raw.is_empty() {
                        continue;
                    }
                    break;
                }
                if let Some(rest) = line.strip_prefix("data:") {
                    let rest = rest.strip_prefix(' ').unwrap_or(rest);
                    match &mut data {
                        Some(existing) => {
                            existing.push('\n');
                            existing.push_str(rest);
                        }
                        None => data = Some(rest.to_string()),
                    }
                }
                raw.push_str(line);
                raw.push('\n');
            }
        }
    }
    raw.push('\n');
    Some(Ok(SseEvent { raw, data }))
}

fn sse_frame(event: &Value) -> String {
    let kind = str_field(event, "type").unwrap_or("message");
    format!("event: {kind}\ndata: {event}\n\n")
}

/// Runs a consultation and returns the `advisor_tool_result` content.
async fn consult(ctx: &AdvisorContext, body: Map<String, Value>) -> Value {
    match tokio::time::timeout(CONSULTATION_TIMEOUT, consult_inner(ctx, body)).await {
        Ok(content) => content,
        Err(_) => error_content("execution_time_exceeded"),
    }
}

async fn consult_inner(ctx: &AdvisorContext, body: Map<String, Value>) -> Value {
    let response = ctx.send(body).await;
    if !is_event_stream(&response) {
        return error_content(error_code_for_status(response.status().as_u16()));
    }
    let mut lines = read_sse_lines_default(Box::pin(body_stream(response.into_body())));
    let mut text = String::new();
    let mut stop_reason: Option<String> = None;
    while let Some(event) = next_event(&mut lines).await {
        let Ok(event) = event else { return error_content("unavailable") };
        let Some(json) = event.data.as_deref().and_then(|data| serde_json::from_str::<Value>(data).ok()) else {
            continue;
        };
        match str_field(&json, "type") {
            Some("content_block_start") => {
                if let Some(block) = json.get("content_block").filter(|block| block_type(block) == Some("text")) {
                    text.push_str(str_field(block, "text").unwrap_or_default());
                }
            }
            Some("content_block_delta") => {
                if let Some(delta) = json.get("delta").filter(|delta| block_type(delta) == Some("text_delta")) {
                    text.push_str(str_field(delta, "text").unwrap_or_default());
                }
            }
            Some("message_delta") => {
                if let Some(reason) = json.get("delta").and_then(|delta| str_field(delta, "stop_reason")) {
                    stop_reason = Some(reason.to_string());
                }
            }
            Some("error") => return error_content(error_code_for_event(json.get("error").unwrap_or(&Value::Null))),
            Some("message_stop") => break,
            _ => {}
        }
    }
    if text.trim().is_empty() {
        return error_content("unavailable");
    }
    json!({ "type": "advisor_result", "text": text, "stop_reason": stop_reason.unwrap_or_else(|| "end_turn".into()) })
}

/// [`consult`] with `: keepalive` comments while it runs.
async fn consult_with_keepalive(emitter: &Emitter, ctx: &AdvisorContext, body: Map<String, Value>) -> io::Result<Value> {
    let consultation = consult(ctx, body);
    tokio::pin!(consultation);
    let mut next_keepalive = Instant::now() + DEFAULT_KEEPALIVE_INTERVAL;
    loop {
        tokio::select! {
            biased;
            content = &mut consultation => return Ok(content),
            _ = tokio::time::sleep_until(next_keepalive) => {
                emitter.enqueue(KEEPALIVE_COMMENT).await?;
                next_keepalive = Instant::now() + DEFAULT_KEEPALIVE_INTERVAL;
            }
        }
    }
}

/// What one executor round produced, in request shape.
#[derive(Default)]
struct Round {
    /// This round's content blocks in index order, each advisor call as a `tool_use`.
    blocks: Vec<Value>,
    /// The ids of the advisor calls, in order.
    advisor_calls: Vec<String>,
    other_tool_calls: bool,
    stop_reason: Option<String>,
    output_tokens: u64,
}

impl Round {
    fn from_message(message: &Map<String, Value>, name: &str) -> Self {
        let mut round = Round::default();
        for block in message.get("content").and_then(Value::as_array).into_iter().flatten() {
            if block_type(block) == Some("tool_use") {
                if str_field(block, "name") == Some(name) {
                    let id = str_field(block, "id").unwrap_or_default().to_string();
                    round.blocks.push(json!({ "type": "tool_use", "id": id, "name": name, "input": {} }));
                    round.advisor_calls.push(id);
                    continue;
                }
                round.other_tool_calls = true;
            }
            if !is_empty_block(block) {
                round.blocks.push(block.clone());
            }
        }
        round.stop_reason = message.get("stop_reason").and_then(Value::as_str).map(str::to_string);
        round.output_tokens = output_tokens(message.get("usage"));
        round
    }

    /// This round as the consultation reads it. A call has no result yet, and a `tool_use`
    /// without one is refused, so the advisor calls are left out and any other call becomes a
    /// note of what the executor is about to run.
    fn as_consulted(&self) -> Vec<Value> {
        self.blocks
            .iter()
            .filter_map(|block| {
                if block_type(block) != Some("tool_use") {
                    return Some(block.clone());
                }
                let id = str_field(block, "id").unwrap_or_default();
                if self.advisor_calls.iter().any(|call| call == id) {
                    return None;
                }
                let input = block.get("input").map(Value::to_string).unwrap_or_default();
                let note = format!(
                    "[About to call {}: {}]",
                    str_field(block, "name").unwrap_or("a tool"),
                    truncate(&input, MAX_PLANNED_CALL_BYTES)
                );
                Some(json!({ "type": "text", "text": note }))
            })
            .collect()
    }
}

fn truncate(text: &str, max_bytes: usize) -> &str {
    if text.len() <= max_bytes {
        return text;
    }
    let mut end = max_bytes;
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    &text[..end]
}

/// A block an upstream refuses to be sent back: text or thinking with nothing in it.
fn is_empty_block(block: &Value) -> bool {
    match block_type(block) {
        Some("text") => str_field(block, "text").is_none_or(|text| text.trim().is_empty()),
        Some("thinking") => {
            str_field(block, "thinking").is_none_or(str::is_empty) && str_field(block, "signature").is_none_or(str::is_empty)
        }
        _ => false,
    }
}

fn output_tokens(usage: Option<&Value>) -> u64 {
    usage.and_then(|usage| usage.get("output_tokens")).and_then(Value::as_u64).unwrap_or(0)
}

/// The loop's state across rounds of one client request.
struct Turn {
    ctx: AdvisorContext,
    tool: AdvisorTool,
    executor: Map<String, Value>,
    /// Messages appended to the executor's history by earlier rounds.
    continuation: Vec<Value>,
    consultations: u64,
    rounds: u64,
    output_tokens: u64,
}

impl Turn {
    fn new(ctx: AdvisorContext, tool: AdvisorTool, executor: Map<String, Value>) -> Self {
        Self { ctx, tool, executor, continuation: Vec::new(), consultations: 0, rounds: 1, output_tokens: 0 }
    }

    /// The result content for each advisor call of `round`, consulting where allowed.
    async fn results(&mut self, round: &Round, emitter: Option<&Emitter>) -> io::Result<Vec<(String, Value)>> {
        let mut results = Vec::with_capacity(round.advisor_calls.len());
        for id in &round.advisor_calls {
            let content = if round.stop_reason.as_deref() != Some("tool_use") {
                // The turn ended inside the call (max_tokens, say): there is nothing to consult on.
                error_content("unavailable")
            } else if self.consultations >= self.tool.consultation_limit() {
                error_content("max_uses_exceeded")
            } else {
                self.consultations += 1;
                let mut turn = self.continuation.clone();
                turn.push(json!({ "role": "assistant", "content": round.as_consulted() }));
                let body = consultation_body(&self.executor, &self.tool, &turn);
                match emitter {
                    Some(emitter) => consult_with_keepalive(emitter, &self.ctx, body).await?,
                    None => consult(&self.ctx, body).await,
                }
            };
            results.push((id.clone(), content));
        }
        Ok(results)
    }

    /// Whether the executor goes on: only a turn that called the advisor and nothing else.
    fn continues(&self, round: &Round) -> bool {
        !round.advisor_calls.is_empty()
            && round.stop_reason.as_deref() == Some("tool_use")
            && !round.other_tool_calls
            && self.rounds < MAX_ROUNDS
    }

    /// The next executor request: this round and its results appended.
    fn next_body(&mut self, round: Round, results: &[(String, Value)]) -> Map<String, Value> {
        self.rounds += 1;
        self.continuation.push(json!({ "role": "assistant", "content": round.blocks }));
        self.continuation.push(json!({
            "role": "user",
            "content": results.iter().map(|(id, content)| tool_result(id, advice_text(Some(content)))).collect::<Vec<_>>(),
        }));
        let mut body = self.executor.clone();
        let mut history = messages(&self.executor).to_vec();
        history.extend(self.continuation.iter().cloned());
        body.insert("messages".into(), Value::Array(history));
        if self.consultations >= self.tool.consultation_limit() {
            without_advisor_tool(&mut body, &self.tool.name);
        }
        body
    }
}

fn result_block(id: &str, content: Value) -> Value {
    json!({ "type": "advisor_tool_result", "tool_use_id": id, "content": content })
}

/// Runs the client's request: executor rounds, consultations, one message back. `body` is the
/// client's own; `safeguards` are left to the caller, which applies them to what this returns.
pub async fn run(ctx: AdvisorContext, body: Map<String, Value>) -> Response {
    let mut executor = rewrite_request(&body);
    executor.remove("safeguards");
    let Some(tool) = declared_tool(&body) else {
        return ctx.send(executor).await;
    };
    let streaming = body.get("stream").and_then(Value::as_bool) == Some(true);
    let first = ctx.send(executor.clone()).await;
    if !first.status().is_success() {
        return first;
    }
    let turn = Turn::new(ctx, tool, executor);
    if streaming && is_event_stream(&first) {
        let (mut parts, upstream) = first.into_parts();
        parts.headers.remove(header::CONTENT_LENGTH);
        let stream = stitched_stream(turn, Box::pin(body_stream(upstream)));
        return Response::from_parts(parts, Body::from_stream(stream));
    }
    run_whole(turn, first).await
}

/// The non-stream loop: one message holding every round's blocks.
async fn run_whole(mut turn: Turn, first: Response) -> Response {
    let mut response = first;
    let mut content: Vec<Value> = Vec::new();
    let mut opening: Option<Map<String, Value>> = None;
    loop {
        let (mut parts, upstream) = response.into_parts();
        let text = safe_response_text(upstream).await;
        let Ok(Value::Object(message)) = serde_json::from_str::<Value>(&text) else {
            return Response::from_parts(parts, Body::from(text));
        };
        let round = Round::from_message(&message, &turn.tool.name);
        turn.output_tokens += round.output_tokens;
        for block in message.get("content").and_then(Value::as_array).into_iter().flatten() {
            let is_call = block_type(block) == Some("tool_use") && str_field(block, "name") == Some(turn.tool.name.as_str());
            if is_call {
                content.push(json!({ "type": "server_tool_use", "id": block.get("id"), "name": turn.tool.name, "input": {} }));
            } else {
                content.push(block.clone());
            }
        }
        let results = turn.results(&round, None).await.unwrap_or_default();
        content.extend(results.iter().map(|(id, result)| result_block(id, result.clone())));
        let opening = opening.get_or_insert_with(|| message.clone());

        if !turn.continues(&round) {
            let mut out = opening.clone();
            out.insert("content".into(), Value::Array(content));
            for key in ["stop_reason", "stop_sequence"] {
                out.insert(key.into(), message.get(key).cloned().unwrap_or(Value::Null));
            }
            let mut usage = message.get("usage").cloned().unwrap_or_else(|| json!({}));
            if let Some(map) = usage.as_object_mut() {
                map.insert("output_tokens".into(), json!(turn.output_tokens));
            }
            out.insert("usage".into(), usage);
            parts.headers.remove(header::CONTENT_LENGTH);
            return Response::from_parts(parts, Body::from(Value::Object(out).to_string()));
        }
        let body = turn.next_body(round, &results);
        response = turn.ctx.send(body).await;
        if !response.status().is_success() {
            return response;
        }
    }
}

/// A content block being relayed, kept so a continuation can send it back.
enum Pending {
    Text(String),
    Thinking { thinking: String, signature: Option<String> },
    ToolUse { start: Value, input: String },
    Advisor(String),
    Other(Value),
}

impl Pending {
    fn start(block: &Value) -> Self {
        match block_type(block) {
            Some("text") => Pending::Text(str_field(block, "text").unwrap_or_default().to_string()),
            Some("thinking") => Pending::Thinking {
                thinking: str_field(block, "thinking").unwrap_or_default().to_string(),
                signature: str_field(block, "signature").map(str::to_string),
            },
            Some("tool_use") => Pending::ToolUse { start: block.clone(), input: String::new() },
            _ => Pending::Other(block.clone()),
        }
    }

    fn apply(&mut self, delta: &Value) {
        match (self, block_type(delta)) {
            (Pending::Text(text), Some("text_delta")) => text.push_str(str_field(delta, "text").unwrap_or_default()),
            (Pending::Thinking { thinking, .. }, Some("thinking_delta")) => {
                thinking.push_str(str_field(delta, "thinking").unwrap_or_default())
            }
            (Pending::Thinking { signature, .. }, Some("signature_delta")) => {
                signature.get_or_insert_with(String::new).push_str(str_field(delta, "signature").unwrap_or_default())
            }
            (Pending::ToolUse { input, .. }, Some("input_json_delta")) => {
                input.push_str(str_field(delta, "partial_json").unwrap_or_default())
            }
            _ => {}
        }
    }

    fn finish(self, name: &str) -> Value {
        match self {
            Pending::Text(text) => json!({ "type": "text", "text": text }),
            Pending::Thinking { thinking, signature } => {
                let mut block = json!({ "type": "thinking", "thinking": thinking });
                if let Some(signature) = signature {
                    block["signature"] = json!(signature);
                }
                block
            }
            Pending::ToolUse { mut start, input } => {
                let parsed = (!input.trim().is_empty()).then(|| serde_json::from_str::<Value>(&input).ok()).flatten();
                if let Some(parsed) = parsed {
                    start["input"] = parsed;
                } else if start.get("input").is_none() {
                    start["input"] = json!({});
                }
                start
            }
            Pending::Advisor(id) => json!({ "type": "tool_use", "id": id, "name": name, "input": {} }),
            Pending::Other(block) => block,
        }
    }
}

/// A streamed round as relayed: the round, and the `message_delta` held back from the client.
struct StreamedRound {
    round: Round,
    /// The client index after this round's last block.
    next_index: usize,
    message_delta: Option<Value>,
    /// The round ended in an `error` event, already relayed.
    failed: bool,
}

/// Relays one executor round live, renumbered by `offset`; holds `message_delta` and
/// `message_stop`, which only the last round sends.
async fn relay_round(emitter: &Emitter, upstream: ByteStream, name: &str, offset: usize, first: bool) -> io::Result<StreamedRound> {
    let mut lines = read_sse_lines_default(upstream);
    let mut blocks: BTreeMap<usize, Pending> = BTreeMap::new();
    let mut out = StreamedRound { round: Round::default(), next_index: offset, message_delta: None, failed: false };
    while let Some(event) = next_event(&mut lines).await {
        let event = event?;
        let Some(mut json) = event.data.as_deref().and_then(|data| serde_json::from_str::<Value>(data).ok()) else {
            emitter.enqueue_str(&event.raw).await?;
            continue;
        };
        let index = json.get("index").and_then(Value::as_u64).map(|index| index as usize);
        let kind = str_field(&json, "type").unwrap_or_default().to_string();
        match kind.as_str() {
            "message_start" => {
                if first {
                    emitter.enqueue_str(&event.raw).await?;
                }
                continue;
            }
            "message_delta" => {
                let delta = json.get("delta");
                out.round.stop_reason = delta.and_then(|d| str_field(d, "stop_reason")).map(str::to_string);
                out.round.output_tokens = output_tokens(json.get("usage"));
                out.message_delta = Some(json);
                continue;
            }
            // The end of the round, whether or not the upstream closes its connection: a CLI
            // tunnel can hold it open, and a client reading the native stream stops here too.
            "message_stop" => break,
            "error" => {
                emitter.enqueue_str(&event.raw).await?;
                out.failed = true;
                break;
            }
            "content_block_start" => {
                let Some(index) = index else {
                    emitter.enqueue_str(&event.raw).await?;
                    continue;
                };
                let block = json.get("content_block").cloned().unwrap_or(Value::Null);
                if block_type(&block) == Some("tool_use") && str_field(&block, "name") == Some(name) {
                    let id = str_field(&block, "id").unwrap_or_default().to_string();
                    json["content_block"] = json!({ "type": "server_tool_use", "id": id, "name": name, "input": {} });
                    out.round.advisor_calls.push(id.clone());
                    blocks.insert(index, Pending::Advisor(id));
                } else {
                    if block_type(&block) == Some("tool_use") {
                        out.round.other_tool_calls = true;
                    }
                    blocks.insert(index, Pending::start(&block));
                }
            }
            "content_block_delta" => match index.and_then(|index| blocks.get_mut(&index)) {
                Some(Pending::Advisor(_)) => continue,
                Some(pending) => pending.apply(json.get("delta").unwrap_or(&Value::Null)),
                None => {}
            },
            _ => {}
        }
        match index {
            Some(index) if offset > 0 || kind == "content_block_start" => {
                json["index"] = json!(index + offset);
                out.next_index = out.next_index.max(index + offset + 1);
                emitter.enqueue_str(&sse_frame(&json)).await?;
            }
            Some(index) => {
                out.next_index = out.next_index.max(index + offset + 1);
                emitter.enqueue_str(&event.raw).await?;
            }
            None => emitter.enqueue_str(&event.raw).await?,
        }
    }
    out.round.blocks =
        blocks.into_values().map(|pending| pending.finish(name)).filter(|block| !is_empty_block(block)).collect();
    Ok(out)
}

/// The `error` event for a continuation that failed before its stream began.
async fn failure_frame(response: Response) -> String {
    let status = response.status();
    let text = safe_response_text(response.into_body()).await;
    let error = serde_json::from_str::<Value>(&text)
        .ok()
        .and_then(|json| json.get("error").filter(|error| error.is_object()).cloned())
        .unwrap_or_else(|| json!({ "type": "api_error", "message": format!("upstream error ({status})") }));
    sse_frame(&json!({ "type": "error", "error": error }))
}

/// The streaming loop: every round relayed into one message.
fn stitched_stream(mut turn: Turn, first: ByteStream) -> ByteStream {
    backpressured_byte_stream(move |emitter| async move {
        let mut upstream = first;
        let mut offset = 0usize;
        let mut first_round = true;
        loop {
            let streamed = relay_round(&emitter, upstream, &turn.tool.name, offset, first_round).await?;
            first_round = false;
            turn.output_tokens += streamed.round.output_tokens;
            if streamed.failed {
                return Ok(());
            }
            let Some(mut message_delta) = streamed.message_delta else { return Ok(()) };
            let round = streamed.round;
            let results = turn.results(&round, Some(&emitter)).await?;
            offset = streamed.next_index;
            for (id, content) in &results {
                let block = result_block(id, content.clone());
                emitter
                    .enqueue_str(&sse_frame(&json!({ "type": "content_block_start", "index": offset, "content_block": block })))
                    .await?;
                emitter.enqueue_str(&sse_frame(&json!({ "type": "content_block_stop", "index": offset }))).await?;
                offset += 1;
            }

            if !turn.continues(&round) {
                if let Some(usage) = message_delta.get_mut("usage").and_then(Value::as_object_mut) {
                    usage.insert("output_tokens".into(), json!(turn.output_tokens));
                } else {
                    message_delta["usage"] = json!({ "output_tokens": turn.output_tokens });
                }
                emitter.enqueue_str(&sse_frame(&message_delta)).await?;
                emitter.enqueue_str(&sse_frame(&json!({ "type": "message_stop" }))).await?;
                return Ok(());
            }
            let body = turn.next_body(round, &results);
            let response = turn.ctx.send(body).await;
            if !response.status().is_success() || !is_event_stream(&response) {
                emitter.enqueue_str(&failure_frame(response).await).await?;
                return Ok(());
            }
            upstream = Box::pin(body_stream(response.into_body()));
        }
    })
}

#[cfg(test)]
mod tests;
