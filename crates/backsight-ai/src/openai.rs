//! OpenAI-style services (`/chat/completions`, `/models`): OpenAI, Gemini through Google's
//! compatible address, OpenRouter, Groq, Mistral, DeepSeek, LM Studio.

use crate::{Error, Format, Provider, request};
use serde_json::{Value, json};

/// No `temperature` (reasoning models refuse it) and no token limit (`max_tokens` is refused by
/// o-series models, and the answer is small).
pub fn body(provider: &Provider, model: &str, piece: &request::Piece) -> Value {
    let format = match provider.format {
        Format::Schema => json!({
            "type": "json_schema",
            "json_schema": { "name": "highlights", "strict": true, "schema": request::schema() },
        }),
        Format::Object => json!({ "type": "json_object" }),
    };
    json!({
        "model": model,
        "messages": [
            { "role": "system", "content": piece.system },
            { "role": "user", "content": piece.user },
        ],
        "response_format": format,
        "stream": true,
    })
}

/// The answer's text; cut off (`finish_reason` "length") counts as a bad answer.
pub fn text(body: &str) -> Result<String, Error> {
    let v: Value = serde_json::from_str(body).map_err(|_| Error::BadAnswer)?;
    // No answer at all (OpenRouter, when the service behind it fails): asking again won't help.
    if v["choices"].as_array().is_some_and(Vec::is_empty) {
        return Err(Error::Down);
    }
    let choice = &v["choices"][0];
    if choice["finish_reason"] == "length" {
        return Err(Error::BadAnswer);
    }
    choice["message"]["content"].as_str().map(str::to_owned).ok_or(Error::BadAnswer)
}

/// The ids in a `{"data": [{"id": …}]}` list (also the Messages API's `/models`). Gemini's
/// compatible address names them `models/gemini-…`; the chat call takes them without that.
/// `None` when it isn't such a list.
pub fn models(body: &str) -> Option<Vec<String>> {
    let v: Value = serde_json::from_str(body).ok()?;
    Some(
        v["data"]
            .as_array()?
            .iter()
            .filter_map(|m| m["id"].as_str())
            .map(|id| id.strip_prefix("models/").unwrap_or(id).to_owned())
            .collect(),
    )
}
