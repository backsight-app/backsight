//! The Messages API (`/messages`, `/models`). Its OpenAI-compatible address is described as not
//! production-ready by its own docs, so Backsight uses this one. The `anthropic-version` header
//! comes from the providers file, so it can change without new code.

use crate::{Error, request};
use serde_json::{Value, json};

/// Required by the API; far more than the answer needs.
const MAX_TOKENS: u32 = 8_000;

/// Structured output through `output_config.format`; no `temperature` (refused from API version
/// 2026-10-21 on).
pub fn body(model: &str, piece: &request::Piece) -> Value {
    json!({
        "model": model,
        "max_tokens": MAX_TOKENS,
        "system": piece.system,
        "messages": [{ "role": "user", "content": piece.user }],
        "output_config": { "format": { "type": "json_schema", "schema": request::schema() } },
        "stream": true,
    })
}

/// The text blocks of the answer; cut off or declined counts as a bad answer.
pub fn text(body: &str) -> Result<String, Error> {
    let v: Value = serde_json::from_str(body).map_err(|_| Error::BadAnswer)?;
    if matches!(v["stop_reason"].as_str(), Some("max_tokens" | "refusal")) {
        return Err(Error::BadAnswer);
    }
    let text: String = v["content"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|b| b["type"] == "text")
        .filter_map(|b| b["text"].as_str())
        .collect();
    if text.is_empty() { Err(Error::BadAnswer) } else { Ok(text) }
}
