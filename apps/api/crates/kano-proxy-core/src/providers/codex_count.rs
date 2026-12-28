//! In-process Anthropic `count_tokens` estimation (docs/api.md § count_tokens).
//!
//! Shared by `codex`, custom `format=openai` endpoints with `count_tokens_mode = "estimate"`,
//! and OpenAI-format CLI providers. Serializes text (system, messages, tool schemas, document
//! text/content blocks) through `tiktoken_rs`'s `o200k_base`, adds image estimates from decoded
//! image headers (PNG/JPEG/GIF/WebP) without decoding full bitmaps, and adds a small per-message
//! framing allowance. Any failure returns `None`, which the route answers as `{"input_tokens": 0}`.
//! A failed count must never surface as an error status, because that sends Claude Code into a
//! parallel `max_tokens: 1` probe burst against the real upstream (measured 2026-08-22).

use base64::Engine;
use serde_json::Value;

use crate::convert::anthropic_client_tools;

/// Fallback image token estimate when dimensions cannot be read (e.g. remote URL or unknown format).
const FALLBACK_IMAGE_TOKENS: u64 = 1000;
const MIN_IMAGE_TOKENS: u64 = 85;
const MAX_IMAGE_TOKENS: u64 = 1600;
const IMAGE_LONG_EDGE_CAP: f64 = 1568.0;
const MESSAGE_FRAMING_TOKENS: u64 = 4;

/// Maximum base64 characters decoded when sniffing image headers (~64 KiB raw, enough for
/// PNG/GIF/WebP headers and JPEG files with large EXIF/ICC blocks before the SOF marker).
const IMAGE_HEADER_B64_PREFIX_MAX: usize = 87_384;

#[derive(Default)]
struct CountAcc {
    texts: Vec<String>,
    extra_tokens: u64,
}

/// A `content` (or `system`) value: a non-empty string, or an array of blocks.
fn push_content(acc: &mut CountAcc, content: Option<&Value>) {
    match content {
        Some(Value::String(text)) if !text.is_empty() => acc.texts.push(text.clone()),
        Some(Value::Array(blocks)) => blocks.iter().for_each(|block| push_block(acc, block)),
        _ => {}
    }
}

fn push_block(acc: &mut CountAcc, block: &Value) {
    if let Some(text) = block.as_str() {
        if !text.is_empty() {
            acc.texts.push(text.to_string());
        }
        return;
    }
    let Some(b) = block.as_object() else { return };
    for key in ["text", "thinking"] {
        if let Some(value) = b.get(key).and_then(Value::as_str).filter(|s| !s.is_empty()) {
            acc.texts.push(value.to_string());
        }
    }
    match b.get("type").and_then(Value::as_str) {
        Some("tool_use") => {
            if let Some(name) = b.get("name").and_then(Value::as_str).filter(|s| !s.is_empty()) {
                acc.texts.push(name.to_string());
            }
            if let Some(input) = b.get("input") {
                acc.texts.push(input.to_string());
            }
        }
        Some("tool_result") => {
            push_content(acc, b.get("content"));
        }
        Some("image") => {
            acc.extra_tokens += estimate_image_block_tokens(b);
        }
        Some("document") => {
            push_document_block(acc, b);
        }
        _ => {}
    }
}

fn push_document_block(acc: &mut CountAcc, block: &serde_json::Map<String, Value>) {
    let Some(source) = block.get("source").and_then(Value::as_object) else { return };
    match source.get("type").and_then(Value::as_str) {
        Some("text") => {
            if let Some(data) = source.get("data").and_then(Value::as_str).filter(|s| !s.is_empty()) {
                acc.texts.push(data.to_string());
            }
        }
        Some("content") => {
            push_content(acc, source.get("content"));
        }
        Some("base64") => {
            if let Some(data) = source.get("data").and_then(Value::as_str).filter(|s| !s.is_empty()) {
                let approx_bytes = (data.len() as u64) * 3 / 4;
                acc.extra_tokens += (approx_bytes / 120).clamp(500, 50_000);
            }
        }
        Some("url") => {
            acc.extra_tokens += FALLBACK_IMAGE_TOKENS;
        }
        _ => {}
    }
}

fn estimate_image_block_tokens(block: &serde_json::Map<String, Value>) -> u64 {
    let Some(source) = block.get("source").and_then(Value::as_object) else {
        return FALLBACK_IMAGE_TOKENS;
    };
    if source.get("type").and_then(Value::as_str) != Some("base64") {
        return FALLBACK_IMAGE_TOKENS;
    }
    let Some(data) = source.get("data").and_then(Value::as_str) else {
        return FALLBACK_IMAGE_TOKENS;
    };
    let Some((width, height)) = decode_base64_prefix(data).and_then(|bytes| image_dimensions(&bytes)) else {
        return FALLBACK_IMAGE_TOKENS;
    };
    tokens_for_image_dimensions(width, height)
}

/// Scales the image's long edge to 1568px (matching Anthropic's vision downscaling) and applies
/// `(w * h) / 750`, clamped to `[85, 1600]`.
fn tokens_for_image_dimensions(width: u32, height: u32) -> u64 {
    if width == 0 || height == 0 {
        return FALLBACK_IMAGE_TOKENS;
    }
    let (mut w, mut h) = (width as f64, height as f64);
    let long_edge = w.max(h);
    if long_edge > IMAGE_LONG_EDGE_CAP {
        let scale = IMAGE_LONG_EDGE_CAP / long_edge;
        w *= scale;
        h *= scale;
    }
    (((w * h) / 750.0).ceil() as u64).clamp(MIN_IMAGE_TOKENS, MAX_IMAGE_TOKENS)
}

/// Decodes at most the first ~64 KiB of a base64 payload (ignoring ASCII whitespace) without
/// allocating the whole image.
fn decode_base64_prefix(data: &str) -> Option<Vec<u8>> {
    let mut clean = String::with_capacity(data.len().min(IMAGE_HEADER_B64_PREFIX_MAX));
    for ch in data.chars() {
        if ch.is_ascii_whitespace() {
            continue;
        }
        clean.push(ch);
        if clean.len() >= IMAGE_HEADER_B64_PREFIX_MAX {
            break;
        }
    }
    let aligned = clean.len() - (clean.len() % 4);
    if aligned == 0 {
        return None;
    }
    base64::engine::general_purpose::STANDARD.decode(&clean[..aligned]).ok()
}

/// Reads `(width, height)` from PNG, GIF, WebP or JPEG headers; returns `None` for anything else.
fn image_dimensions(bytes: &[u8]) -> Option<(u32, u32)> {
    // PNG: 8-byte signature + IHDR length(4) + "IHDR"(4) + width(4 BE) + height(4 BE)
    if bytes.len() >= 24 && &bytes[..8] == b"\x89PNG\r\n\x1a\n" && &bytes[12..16] == b"IHDR" {
        let w = u32::from_be_bytes([bytes[16], bytes[17], bytes[18], bytes[19]]);
        let h = u32::from_be_bytes([bytes[20], bytes[21], bytes[22], bytes[23]]);
        return (w > 0 && h > 0).then_some((w, h));
    }
    // GIF87a / GIF89a: logical screen width/height at offsets 6..10 (LE u16)
    if bytes.len() >= 10 && (&bytes[..6] == b"GIF87a" || &bytes[..6] == b"GIF89a") {
        let w = u16::from_le_bytes([bytes[6], bytes[7]]) as u32;
        let h = u16::from_le_bytes([bytes[8], bytes[9]]) as u32;
        return (w > 0 && h > 0).then_some((w, h));
    }
    // WebP: RIFF....WEBP + VP8X / VP8L / VP8
    if bytes.len() >= 30 && &bytes[..4] == b"RIFF" && &bytes[8..12] == b"WEBP" {
        match &bytes[12..16] {
            b"VP8X" => {
                let w = 1 + (bytes[24] as u32 | ((bytes[25] as u32) << 8) | ((bytes[26] as u32) << 16));
                let h = 1 + (bytes[27] as u32 | ((bytes[28] as u32) << 8) | ((bytes[29] as u32) << 16));
                return Some((w, h));
            }
            b"VP8L" if bytes[20] == 0x2f => {
                let bits = u32::from_le_bytes([bytes[21], bytes[22], bytes[23], bytes[24]]);
                let w = (bits & 0x3fff) + 1;
                let h = ((bits >> 14) & 0x3fff) + 1;
                return Some((w, h));
            }
            b"VP8 " if bytes[23..26] == [0x9d, 0x01, 0x2a] => {
                let w = (u16::from_le_bytes([bytes[26], bytes[27]]) & 0x3fff) as u32;
                let h = (u16::from_le_bytes([bytes[28], bytes[29]]) & 0x3fff) as u32;
                return (w > 0 && h > 0).then_some((w, h));
            }
            _ => return None,
        }
    }
    // JPEG: SOI (FF D8), then walk markers until SOF0..SOF15 (excluding DHT/JPG/DAC)
    if bytes.len() >= 4 && bytes[0] == 0xff && bytes[1] == 0xd8 {
        let mut i = 2usize;
        while i + 1 < bytes.len() {
            if bytes[i] != 0xff {
                i += 1;
                continue;
            }
            while i < bytes.len() && bytes[i] == 0xff {
                i += 1;
            }
            if i >= bytes.len() {
                break;
            }
            let marker = bytes[i];
            i += 1;
            // Standalone markers with no length field (RST0..RST7, SOI, EOI, TEM)
            if marker == 0x00 || marker == 0x01 || (0xd0..=0xd9).contains(&marker) {
                continue;
            }
            if i + 2 > bytes.len() {
                break;
            }
            let seg_len = u16::from_be_bytes([bytes[i], bytes[i + 1]]) as usize;
            if seg_len < 2 || i + seg_len > bytes.len() {
                break;
            }
            let is_sof = matches!(marker, 0xc0..=0xc3 | 0xc5..=0xc7 | 0xc9..=0xcb | 0xcd..=0xcf);
            if is_sof && seg_len >= 7 {
                let h = u16::from_be_bytes([bytes[i + 3], bytes[i + 4]]) as u32;
                let w = u16::from_be_bytes([bytes[i + 5], bytes[i + 6]]) as u32;
                return (w > 0 && h > 0).then_some((w, h));
            }
            i += seg_len;
        }
    }
    None
}

/// Collects text segments and non-text token estimates (images, base64 documents, message framing)
/// from an Anthropic `count_tokens` body.
fn collect_anthropic_counts(body: &Value) -> CountAcc {
    let mut acc = CountAcc::default();
    push_content(&mut acc, body.get("system"));
    let messages = body.get("messages").and_then(Value::as_array).map(Vec::as_slice).unwrap_or(&[]);
    for message in messages {
        acc.extra_tokens += MESSAGE_FRAMING_TOKENS;
        push_content(&mut acc, message.get("content"));
    }
    for tool in body.get("tools").and_then(Value::as_array).map(Vec::as_slice).unwrap_or(&[]) {
        let Some(tool) = tool.as_object() else { continue };
        // The bash and text editor tools count with the parameters the conversion sends.
        let tool = anthropic_client_tools::with_schema(tool);
        if let Some(name) = tool.get("name").and_then(Value::as_str).filter(|s| !s.is_empty()) {
            acc.texts.push(name.to_string());
        }
        if let Some(description) = tool.get("description").and_then(Value::as_str).filter(|s| !s.is_empty()) {
            acc.texts.push(description.to_string());
        }
        if let Some(schema) = tool.get("input_schema") {
            acc.texts.push(schema.to_string());
        }
    }
    acc
}

/// `o200k_base` (the gpt-4o/o1/gpt-5 family encoding) over already-serialized segments.
/// `None` when the tokenizer is unavailable, so every caller degrades rather than errors.
fn count_texts_o200k(texts: &[String]) -> Option<u64> {
    /// Loaded once per process: the ranks are a multi-MB parse, and a stream must
    /// never pay for them, so nothing but the first count touches this.
    static O200K: once_cell::sync::Lazy<Option<tiktoken_rs::CoreBPE>> =
        once_cell::sync::Lazy::new(|| tiktoken_rs::o200k_base().ok());
    let bpe = O200K.as_ref()?;
    let mut total = 0u64;
    for text in texts {
        total += bpe.encode_ordinary(text).len() as u64;
    }
    Some(total)
}

/// The local `count_tokens` answer for an Anthropic request body, or `None` when no count
/// could be obtained (the route then answers the sentinel `{"input_tokens": 0}`).
pub fn count_anthropic_tokens(body: &Value) -> Option<u64> {
    let acc = collect_anthropic_counts(body);
    let text_tokens = count_texts_o200k(&acc.texts)?;
    Some(text_tokens + acc.extra_tokens)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn png_header_b64(width: u32, height: u32) -> String {
        let mut bytes = Vec::with_capacity(24);
        bytes.extend_from_slice(b"\x89PNG\r\n\x1a\n");
        bytes.extend_from_slice(&13u32.to_be_bytes());
        bytes.extend_from_slice(b"IHDR");
        bytes.extend_from_slice(&width.to_be_bytes());
        bytes.extend_from_slice(&height.to_be_bytes());
        base64::engine::general_purpose::STANDARD.encode(bytes)
    }

    fn jpeg_header_b64(width: u16, height: u16) -> String {
        let mut bytes = vec![0xff, 0xd8, 0xff, 0xe0, 0x00, 0x04, 0x00, 0x00]; // SOI + dummy APP0
        bytes.extend_from_slice(&[0xff, 0xc0, 0x00, 0x0b, 0x08]); // SOF0, len=11, precision=8
        bytes.extend_from_slice(&height.to_be_bytes());
        bytes.extend_from_slice(&width.to_be_bytes());
        bytes.extend_from_slice(&[0x03, 0x01, 0x11, 0x00]); // 3 components
        base64::engine::general_purpose::STANDARD.encode(bytes)
    }

    fn gif_header_b64(width: u16, height: u16) -> String {
        let mut bytes = b"GIF89a".to_vec();
        bytes.extend_from_slice(&width.to_le_bytes());
        bytes.extend_from_slice(&height.to_le_bytes());
        base64::engine::general_purpose::STANDARD.encode(bytes)
    }

    #[test]
    fn serializes_system_blocks_message_block_types_and_tool_declarations() {
        let acc = collect_anthropic_counts(&json!({
            "system": [{ "type": "text", "text": "sys" }],
            "messages": [
                { "role": "user", "content": "plain" },
                { "role": "assistant", "content": [
                    { "type": "thinking", "thinking": "hmm", "signature": "sig" },
                    { "type": "text", "text": "answer" },
                    { "type": "tool_use", "id": "t1", "name": "run", "input": { "cmd": "ls" } },
                ] },
                { "role": "user", "content": [
                    { "type": "tool_result", "tool_use_id": "t1", "content": [{ "type": "text", "text": "ok" }] },
                ] },
            ],
            "tools": [{ "name": "run", "description": "runs", "input_schema": { "type": "object" } }],
        }));
        assert_eq!(
            acc.texts,
            vec![
                "sys",
                "plain",
                "hmm",
                "answer",
                "run",
                r#"{"cmd":"ls"}"#,
                "ok",
                "run",
                "runs",
                r#"{"type":"object"}"#,
            ]
        );
        assert_eq!(acc.extra_tokens, 3 * MESSAGE_FRAMING_TOKENS);
    }

    #[test]
    fn counts_the_bash_tool_with_the_parameters_the_conversion_sends() {
        let acc = collect_anthropic_counts(&json!({
            "messages": [{ "role": "user", "content": "hi" }],
            "tools": [{ "type": "bash_20250124", "name": "bash" }],
        }));
        assert_eq!(acc.texts.len(), 4, "{:?}", acc.texts);
        assert_eq!(acc.texts[1], "bash");
        assert!(acc.texts[3].contains(r#""restart""#), "{:?}", acc.texts);
    }

    #[test]
    fn estimates_image_blocks_from_headers_and_falls_back_for_unknown_or_url_images() {
        // 1000x750 PNG -> (1000 * 750) / 750 = 1000 tokens
        let png = png_header_b64(1000, 750);
        let body = json!({
            "messages": [{ "role": "user", "content": [
                { "type": "image", "source": { "type": "base64", "media_type": "image/png", "data": png } },
                { "type": "redacted_thinking", "data": "opaque" },
                { "type": "text", "text": "hello world" },
            ] }],
        });
        assert_eq!(count_anthropic_tokens(&body), Some(2 + 1000 + MESSAGE_FRAMING_TOKENS));

        // 3000x2000 JPEG scales down to 1568x1045.33 -> ~2186 -> capped at 1600
        let jpeg = jpeg_header_b64(3000, 2000);
        let jpeg_body = json!({
            "messages": [{ "role": "user", "content": [
                { "type": "image", "source": { "type": "base64", "media_type": "image/jpeg", "data": jpeg } },
            ] }],
        });
        assert_eq!(count_anthropic_tokens(&jpeg_body), Some(MAX_IMAGE_TOKENS + MESSAGE_FRAMING_TOKENS));

        // Tiny 32x32 GIF -> clamped to MIN_IMAGE_TOKENS (85)
        let gif = gif_header_b64(32, 32);
        let gif_body = json!({
            "messages": [{ "role": "user", "content": [
                { "type": "image", "source": { "type": "base64", "media_type": "image/gif", "data": gif } },
            ] }],
        });
        assert_eq!(count_anthropic_tokens(&gif_body), Some(MIN_IMAGE_TOKENS + MESSAGE_FRAMING_TOKENS));

        // Unparseable base64 or URL image uses FALLBACK_IMAGE_TOKENS (1000)
        let url_body = json!({
            "messages": [{ "role": "user", "content": [
                { "type": "image", "source": { "type": "url", "url": "https://example.test/a.png" } },
                { "type": "image", "source": { "type": "base64", "media_type": "image/png", "data": "AAAA" } },
            ] }],
        });
        assert_eq!(count_anthropic_tokens(&url_body), Some(2 * FALLBACK_IMAGE_TOKENS + MESSAGE_FRAMING_TOKENS));
    }

    #[test]
    fn counts_document_text_content_and_base64_blocks() {
        let acc = collect_anthropic_counts(&json!({
            "messages": [{ "role": "user", "content": [
                { "type": "document", "source": { "type": "text", "media_type": "text/plain", "data": "hello world" } },
                { "type": "document", "source": { "type": "content", "content": [
                    { "type": "text", "text": "hello world" },
                    { "type": "image", "source": { "type": "base64", "media_type": "image/png", "data": png_header_b64(1000, 750) } },
                ] } },
                { "type": "document", "source": { "type": "base64", "media_type": "application/pdf", "data": "A".repeat(1600) } },
            ] }],
        }));
        assert_eq!(acc.texts, vec!["hello world", "hello world"]);
        assert_eq!(acc.extra_tokens, MESSAGE_FRAMING_TOKENS + 1000 + 500);
    }

    #[test]
    fn a_plain_string_system_and_an_empty_body_are_handled() {
        assert_eq!(collect_anthropic_counts(&json!({ "system": "be terse" })).texts, vec!["be terse"]);
        assert!(collect_anthropic_counts(&json!({ "system": "" })).texts.is_empty());
        assert!(collect_anthropic_counts(&json!({})).texts.is_empty());
    }

    #[test]
    fn counts_in_process_with_o200k_base() {
        // Pinned against the public tokenizer: "hello world" is two o200k_base tokens.
        assert_eq!(count_texts_o200k(&["hello world".to_string()]), Some(2));
        assert_eq!(count_texts_o200k(&["hello world".to_string(), "hello world".to_string()]), Some(4));
        assert_eq!(count_texts_o200k(&[]), Some(0));
    }

    #[test]
    fn a_body_with_no_countable_text_counts_zero_not_an_error() {
        assert_eq!(count_anthropic_tokens(&json!({ "messages": [] })), Some(0));
    }
}
