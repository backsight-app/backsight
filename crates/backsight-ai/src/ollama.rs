//! Ollama's own API (`/api/chat`, `/api/tags`): the only one where Backsight can set how much text
//! the model reads (`num_ctx`; Ollama's default depends on the graphics card and is often 4,096
//! tokens, too little for 20 minutes of talking).

use crate::{Error, request};
use serde_json::{Value, json};

/// The least and most text the model is told to read, in tokens.
const LEAST_CTX: u64 = 8_192;
const MOST_CTX: u64 = 32_768;

pub fn body(model: &str, piece: &request::Piece) -> Value {
    json!({
        "model": model,
        "messages": [
            { "role": "system", "content": piece.system },
            { "role": "user", "content": piece.user },
        ],
        "stream": true,
        // Reasoning models would otherwise think for minutes on a CPU, and put it in the answer.
        "think": false,
        "format": request::schema(),
        // No `num_thread`: Ollama's own default (llama.cpp's, the physical cores) is faster than more
        // threads and the same on every request, so the model isn't loaded again.
        "options": { "num_ctx": context(piece) },
    })
}

/// Room for the question (about 3 characters a token) and an answer, in steps of 4,096.
fn context(piece: &request::Piece) -> u64 {
    let tokens = piece.longest.max(piece.system.len() + piece.user.len()) as u64 / 3 + 4_096;
    tokens.div_ceil(4_096).saturating_mul(4_096).clamp(LEAST_CTX, MOST_CTX)
}

pub fn text(body: &str) -> Result<String, Error> {
    let v: Value = serde_json::from_str(body).map_err(|_| Error::BadAnswer)?;
    if v["done_reason"] == "length" {
        return Err(Error::BadAnswer);
    }
    v["message"]["content"].as_str().map(str::to_owned).ok_or(Error::BadAnswer)
}

/// The percent of `model` in the graphics card's memory, from `/api/ps` (`size_vram` of
/// `size`): below 100 the rest runs on the processor, several times slower. `None` when it isn't
/// loaded or the list can't be read.
pub fn on_card(body: &str, model: &str) -> Option<u8> {
    let v: Value = serde_json::from_str(body).ok()?;
    let m = v["models"].as_array()?.iter().find(|m| m["name"] == model || m["model"] == model)?;
    let (size, vram) = (m["size"].as_u64()?, m["size_vram"].as_u64()?);
    (size > 0).then(|| (vram.min(size) * 100 / size) as u8)
}

/// Bytes of every loaded model in the graphics card's memory, from `/api/ps` (`size_vram`).
pub fn loaded_on_card(body: &str) -> Option<u64> {
    let v: Value = serde_json::from_str(body).ok()?;
    Some(v["models"].as_array()?.iter().filter_map(|m| m["size_vram"].as_u64()).fold(0, u64::saturating_add))
}

/// What Backsight says about a cloud model.
pub const CLOUD: &str =
    "That model runs on Ollama's online service, not on this PC. Pick a model you downloaded in Ollama.";

/// Whether `model` is one of Ollama's cloud models, which the local server passes on to its
/// online service (named like `gpt-oss:120b-cloud` or `glm-5:cloud`).
// shortcut: known by the name only (Ollama's docs don't name a field for it), upgrade if Ollama
// documents one in /api/tags.
pub fn cloud(model: &str) -> bool {
    let m = model.to_ascii_lowercase();
    m.ends_with("-cloud") || m.ends_with(":cloud")
}

/// The names in `/api/tags`, without cloud models (they would send the words online) and without
/// entries naming a remote host. `None` when it isn't such a list.
pub fn models(body: &str) -> Option<Vec<String>> {
    Some(sized(body)?.into_iter().map(|(name, _)| name).collect())
}

/// [`models`] with each one's bytes on disk (0 when not said).
pub fn sized(body: &str) -> Option<Vec<(String, u64)>> {
    let v: Value = serde_json::from_str(body).ok()?;
    Some(
        v["models"]
            .as_array()?
            .iter()
            .filter(|m| m.get("remote_host").is_none_or(|h| h.as_str().unwrap_or("").is_empty()))
            .filter_map(|m| Some((m["name"].as_str()?.to_owned(), m["size"].as_u64().unwrap_or(0))))
            .filter(|(m, _)| !cloud(m))
            .collect(),
    )
}

/// Ollama's version from `/api/version`, cut short and without control characters (it is logged).
pub fn version(body: &str) -> Option<String> {
    let v: Value = serde_json::from_str(body).ok()?;
    v["version"].as_str().map(|s| s.chars().filter(|c| !c.is_control()).take(40).collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_context_grows_with_the_question_within_limits() {
        let p = |n: usize| request::Piece { start_ms: 0, end_ms: 1, system: "", user: "x".repeat(n), longest: 0 };
        assert_eq!(context(&p(10)), LEAST_CTX);
        assert_eq!(context(&p(30_000)), 16_384);
        assert_eq!(context(&p(10_000_000)), MOST_CTX);
        // A short last part of a long ask gets the same size: no second load.
        assert_eq!(context(&request::Piece { longest: 30_000, ..p(10) }), 16_384);
    }

    #[test]
    fn ollama_picks_its_own_threads() {
        let p = request::Piece { start_ms: 0, end_ms: 1, system: "", user: "x".into(), longest: 0 };
        let options = body("m", &p)["options"].clone();
        assert_eq!(options, serde_json::json!({ "num_ctx": 8_192 }), "only the text room");
    }

    #[test]
    fn tags_give_sizes_and_the_version_is_read() {
        let tags = r#"{"models":[{"name":"qwen3:8b","size":5225388164},{"name":"odd"},{"name":"x:cloud","size":1},
            {"name":"far","size":2,"remote_host":"https://ollama.com"},{"size":3}]}"#;
        assert_eq!(sized(tags), Some(vec![("qwen3:8b".into(), 5_225_388_164), ("odd".into(), 0)]));
        assert_eq!(models(tags), Some(vec!["qwen3:8b".into(), "odd".into()]));
        assert_eq!(sized("[]"), None);
        assert_eq!(version(r#"{"version":"0.40.16"}"#).as_deref(), Some("0.40.16"));
        assert_eq!(version(r#"{"version":5}"#), None);
        assert_eq!(version("nope"), None);
    }

    #[test]
    fn the_share_on_the_graphics_card_comes_from_the_loaded_list() {
        // qwen3:8b on a 4 GB laptop card: 30 % on the card.
        let ps = r#"{"models":[{"name":"qwen3:8b","model":"qwen3:8b","size":7837298195,"size_vram":2387649495}]}"#;
        assert_eq!(on_card(ps, "qwen3:8b"), Some(30));
        assert_eq!(on_card(ps, "qwen3:4b"), None, "not loaded");
        assert_eq!(on_card(r#"{"models":[{"name":"a","size":0,"size_vram":0}]}"#, "a"), None);
        assert_eq!(on_card(r#"{"models":[{"name":"a","size":10,"size_vram":99}]}"#, "a"), Some(100));
        assert_eq!(on_card("not json", "a"), None);
        assert_eq!(loaded_on_card(ps), Some(2_387_649_495));
        let two = r#"{"models":[{"size_vram":5},{"size_vram":18446744073709551615},{"name":"x"}]}"#;
        assert_eq!(loaded_on_card(two), Some(u64::MAX));
        assert_eq!((loaded_on_card(r#"{"models":[]}"#), loaded_on_card("{}")), (Some(0), None));
    }
}
