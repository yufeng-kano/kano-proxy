//! Writing an Anthropic Messages stream: the events, the block indices and the usage objects
//! every converter to that wire has to get right the same way. When a block may open, and what
//! waits for what, is each converter's own.

use bytes::Bytes;
use serde_json::{json, Map, Value};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BlockKind {
    Text,
    Thinking,
    ToolUse,
    Image,
}

/// Anthropic content blocks are strictly sequential, so at most one is open and a delta always
/// belongs to it.
pub struct AnthropicSseWriter {
    msg_id: String,
    model: String,
    started: bool,
    next_index: usize,
    open: Option<BlockKind>,
    out: Vec<u8>,
}

impl AnthropicSseWriter {
    pub fn new(msg_id: String, model: &str) -> Self {
        Self { msg_id, model: model.to_string(), started: false, next_index: 0, open: None, out: Vec::new() }
    }

    /// Everything written since the last call.
    pub fn take(&mut self) -> Bytes {
        Bytes::from(std::mem::take(&mut self.out))
    }

    pub fn msg_id(&self) -> &str {
        &self.msg_id
    }

    /// Whether `message_start` went out.
    pub fn started(&self) -> bool {
        self.started
    }

    /// The index the next block takes, which is also how many were opened so far.
    pub fn next_index(&self) -> usize {
        self.next_index
    }

    pub fn open_block(&self) -> Option<BlockKind> {
        self.open
    }

    fn event(&mut self, event: &str, data: Value) {
        self.out.extend_from_slice(format!("event: {event}\ndata: {data}\n\n").as_bytes());
    }

    pub fn start(&mut self, usage: Map<String, Value>) {
        self.started = true;
        let data = json!({
            "type": "message_start",
            "message": {
                "id": self.msg_id,
                "type": "message",
                "role": "assistant",
                "model": self.model,
                "content": [],
                "stop_reason": null,
                "stop_sequence": null,
                "usage": usage,
            },
        });
        self.event("message_start", data);
    }

    /// Open a block, closing the one before it.
    pub fn open(&mut self, kind: BlockKind, content_block: Value) {
        self.close();
        let index = self.next_index;
        self.next_index += 1;
        self.open = Some(kind);
        self.event(
            "content_block_start",
            json!({ "type": "content_block_start", "index": index, "content_block": content_block }),
        );
    }

    pub fn open_text(&mut self) {
        self.open(BlockKind::Text, json!({ "type": "text", "text": "" }));
    }

    pub fn open_thinking(&mut self) {
        self.open(BlockKind::Thinking, json!({ "type": "thinking", "thinking": "" }));
    }

    pub fn open_tool_use(&mut self, id: &str, name: &str) {
        self.open(BlockKind::ToolUse, json!({ "type": "tool_use", "id": id, "name": name, "input": {} }));
    }

    fn delta(&mut self, delta: Value) {
        debug_assert!(self.open.is_some(), "a delta needs an open block");
        let index = self.next_index.saturating_sub(1);
        self.event("content_block_delta", json!({ "type": "content_block_delta", "index": index, "delta": delta }));
    }

    pub fn text_delta(&mut self, text: &str) {
        self.delta(json!({ "type": "text_delta", "text": text }));
    }

    pub fn thinking_delta(&mut self, thinking: &str) {
        self.delta(json!({ "type": "thinking_delta", "thinking": thinking }));
    }

    pub fn signature_delta(&mut self, signature: &str) {
        self.delta(json!({ "type": "signature_delta", "signature": signature }));
    }

    pub fn input_json_delta(&mut self, partial_json: &str) {
        self.delta(json!({ "type": "input_json_delta", "partial_json": partial_json }));
    }

    /// Close the open block, if any.
    pub fn close(&mut self) {
        if self.open.take().is_some() {
            let index = self.next_index - 1;
            self.event("content_block_stop", json!({ "type": "content_block_stop", "index": index }));
        }
    }

    /// `message_delta` and `message_stop`.
    pub fn finish(&mut self, stop_reason: &str, usage: Map<String, Value>) {
        self.close();
        self.event(
            "message_delta",
            json!({
                "type": "message_delta",
                "delta": { "stop_reason": stop_reason, "stop_sequence": null },
                "usage": usage,
            }),
        );
        self.event("message_stop", json!({ "type": "message_stop" }));
    }

    /// The turn failed: the one event that ends a stream without `message_stop`.
    pub fn error(&mut self, message: &str) {
        self.event("error", json!({ "type": "error", "error": { "type": "api_error", "message": message } }));
    }
}

/// Counts from an upstream whose prompt total includes the cached tokens; Anthropic's
/// `input_tokens` excludes them.
#[derive(Debug, Default)]
pub struct PromptInclusiveUsage {
    pub prompt: Option<i64>,
    pub completion: Option<i64>,
    pub cache_read: Option<i64>,
    pub cache_creation: Option<i64>,
}

impl PromptInclusiveUsage {
    fn input_tokens(&self) -> Option<i64> {
        self.prompt.map(|prompt| prompt - self.cache_read.unwrap_or(0) - self.cache_creation.unwrap_or(0))
    }

    fn with_cache(&self, mut usage: Map<String, Value>) -> Map<String, Value> {
        if let Some(value) = self.cache_read {
            usage.insert("cache_read_input_tokens".into(), json!(value));
        }
        if let Some(value) = self.cache_creation {
            usage.insert("cache_creation_input_tokens".into(), json!(value));
        }
        usage
    }

    /// `message_start.usage.input_tokens` is what an Anthropic client shows as its context size,
    /// so it carries the real count whenever the upstream has already reported one. Most report
    /// usage only at the end, after this event must be on the wire, and then it stays `0`: there
    /// is no honest number to invent and the stream cannot be buffered to wait for one.
    pub fn at_start(&self) -> Map<String, Value> {
        let mut usage = Map::new();
        usage.insert("input_tokens".into(), json!(self.input_tokens().unwrap_or(0).max(0)));
        usage.insert("output_tokens".into(), json!(0));
        self.with_cache(usage)
    }

    /// `estimated_output` stands in where the upstream reported no completion count.
    pub fn at_finish(&self, estimated_output: i64) -> Map<String, Value> {
        let mut usage = Map::new();
        if let Some(input_tokens) = self.input_tokens() {
            usage.insert("input_tokens".into(), json!(input_tokens));
        }
        usage.insert("output_tokens".into(), json!(self.completion.unwrap_or(estimated_output)));
        self.with_cache(usage)
    }
}
