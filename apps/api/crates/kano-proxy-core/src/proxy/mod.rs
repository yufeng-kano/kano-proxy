//! Dispatch: the candidate walk, the client-facing stream and what wraps it (docs/api.md).

pub mod advisor;
pub mod dispatch;
pub mod dispatch_anthropic_via_openai;
pub mod dispatch_audio;
pub mod dispatch_walk;
pub mod echo_model;
pub mod request_json;
pub mod safeguard;
pub mod sse;
pub mod usage_cost;
pub mod wire;
pub mod wire_anthropic;
pub mod wire_openai;
