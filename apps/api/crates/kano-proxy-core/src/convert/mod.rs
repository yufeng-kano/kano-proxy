//! Protocol conversion between the client wires and the upstream ones (docs/api.md). Requests
//! and streams in, requests and streams out: nothing here knows an adapter, an account or a route,
//! so `providers` and `proxy` both build on it.

pub mod anthropic_client_tools;
pub mod anthropic_sse;
pub mod backpressure;
pub mod codex_openai;
pub mod gemini_anthropic;
pub mod gemini_openai;
pub mod gemini_wire;
pub mod grok_anthropic;
pub mod grok_encrypted_content;
pub mod openai_anthropic;
pub mod request;
pub mod request_edits;
pub mod responses_openai;
pub mod sse_error_rewrite;
pub mod sse_lines;
