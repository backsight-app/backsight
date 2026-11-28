//! Streamed answers, read as they are written so the progress line shows real words (see
//! platform-notes.md): Ollama sends one JSON object per line, OpenAI-style services and the
//! Messages API send server-sent events (`data: {...}` lines). A service that ignores `stream` and
//! sends one whole answer is read by the kind's own whole-answer reader at the end.

use crate::Kind;
use serde_json::Value;

/// The answer so far.
#[derive(Debug, Default)]
pub(crate) struct Streamed {
    pub text: String,
    /// The service said it is done.
    pub ended: bool,
    /// Cut off at its length limit, or declined: a bad answer.
    pub cut: bool,
}

/// Reads one line of `kind`'s stream into `s`. `Err((status, body))`: the service sent an error
/// in the stream (an overloaded service, a model that crashed), read like an error answer.
pub(crate) fn feed(kind: Kind, line: &str, s: &mut Streamed) -> Result<(), (u16, String)> {
    let line = line.trim();
    let data = match kind {
        Kind::Ollama => line,
        // `event:` and `id:` lines, `:` comments (OpenRouter's keep-alives) and blank lines.
        _ => match line.strip_prefix("data:") {
            Some(d) => d.trim(),
            None => return Ok(()),
        },
    };
    if data == "[DONE]" {
        s.ended = true;
        return Ok(());
    }
    // Not a stream line: part of a whole answer, read at the end.
    let Ok(v) = serde_json::from_str::<Value>(data) else { return Ok(()) };
    let error = &v["error"];
    if !error.is_null() && (kind != Kind::Messages || v["type"] == "error") {
        let status = error["code"].as_u64().filter(|c| (400..600).contains(c)).map_or(500, |c| c as u16);
        return Err((status, data.to_owned()));
    }
    let mut add = |t: &Value| {
        if let Some(t) = t.as_str() {
            s.text.push_str(t);
        }
    };
    match kind {
        Kind::Ollama => {
            add(&v["message"]["content"]);
            if v["done"] == true {
                s.ended = true;
                s.cut = v["done_reason"] == "length";
            }
        }
        Kind::Openai => {
            let choice = &v["choices"][0];
            add(&choice["delta"]["content"]);
            s.cut |= choice["finish_reason"] == "length";
        }
        Kind::Messages => match v["type"].as_str() {
            Some("content_block_delta") if v["delta"]["type"] == "text_delta" => add(&v["delta"]["text"]),
            Some("message_delta") => {
                s.cut |= matches!(v["delta"]["stop_reason"].as_str(), Some("max_tokens" | "refusal"));
            }
            Some("message_stop") => s.ended = true,
            _ => {}
        },
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn read(kind: Kind, body: &str) -> (Streamed, Option<(u16, String)>) {
        let mut s = Streamed::default();
        let error = body.lines().find_map(|l| feed(kind, l, &mut s).err());
        (s, error)
    }

    #[test]
    fn each_kinds_stream_is_read_as_its_docs_describe() {
        let (s, e) = read(
            Kind::Ollama,
            "{\"message\":{\"role\":\"assistant\",\"content\":\"{\\\"pi\"},\"done\":false}\n\
             {\"message\":{\"content\":\"cks\\\": []}\"},\"done\":false}\n\
             {\"message\":{\"content\":\"\"},\"done\":true,\"done_reason\":\"stop\",\"eval_count\":9}\n",
        );
        assert_eq!((s.text.as_str(), s.ended, s.cut, e), ("{\"picks\": []}", true, false, None));

        let (s, _) = read(
            Kind::Openai,
            ": OPENROUTER PROCESSING\n\n\
             data: {\"object\":\"chat.completion.chunk\",\"choices\":[{\"delta\":{\"role\":\"assistant\",\"content\":\"\"}}]}\n\n\
             data: {\"choices\":[{\"delta\":{\"content\":\"Hi\"},\"finish_reason\":null}]}\n\n\
             data: {\"choices\":[{\"delta\":{},\"finish_reason\":\"stop\"}]}\n\n\
             data: {\"choices\":[],\"usage\":{\"total_tokens\":5}}\n\n\
             data: [DONE]\n",
        );
        assert_eq!((s.text.as_str(), s.ended, s.cut), ("Hi", true, false));

        let (s, _) = read(
            Kind::Messages,
            "event: message_start\ndata: {\"type\":\"message_start\",\"message\":{\"content\":[]}}\n\n\
             event: ping\ndata: {\"type\": \"ping\"}\n\n\
             event: content_block_delta\ndata: {\"type\":\"content_block_delta\",\"index\":0,\"delta\":{\"type\":\"text_delta\",\"text\":\"Hel\"}}\n\n\
             event: content_block_delta\ndata: {\"type\":\"content_block_delta\",\"index\":0,\"delta\":{\"type\":\"text_delta\",\"text\":\"lo\"}}\n\n\
             event: message_delta\ndata: {\"type\":\"message_delta\",\"delta\":{\"stop_reason\":\"end_turn\"}}\n\n\
             event: message_stop\ndata: {\"type\":\"message_stop\"}\n",
        );
        assert_eq!((s.text.as_str(), s.ended, s.cut), ("Hello", true, false));
    }

    #[test]
    fn a_cut_off_answer_and_an_error_in_the_stream_are_seen() {
        let (s, _) = read(Kind::Ollama, "{\"message\":{\"content\":\"{\"},\"done\":true,\"done_reason\":\"length\"}");
        assert!(s.cut);
        let (s, _) =
            read(Kind::Openai, "data: {\"choices\":[{\"delta\":{\"content\":\"{\"},\"finish_reason\":\"length\"}]}");
        assert!(s.cut);
        let (s, _) =
            read(Kind::Messages, "data: {\"type\":\"message_delta\",\"delta\":{\"stop_reason\":\"max_tokens\"}}");
        assert!(s.cut);
        let overloaded =
            "data: {\"type\": \"error\", \"error\": {\"type\": \"overloaded_error\", \"message\": \"Overloaded\"}}";
        assert_eq!(read(Kind::Messages, overloaded).1.map(|e| e.0), Some(500));
        let (_, e) = read(Kind::Openai, "data: {\"error\":{\"code\":429,\"message\":\"Rate limited\"}}");
        assert_eq!(e.map(|e| e.0), Some(429), "OpenRouter's status in the error");
        let (_, e) = read(Kind::Ollama, "{\"error\":\"model runner has unexpectedly stopped\"}");
        assert_eq!(e.map(|e| e.0), Some(500));
        // A whole answer (the service ignored `stream`) adds nothing here: it is read at the end.
        let (s, e) = read(Kind::Openai, "{\"choices\":[{\"message\":{\"content\":\"x\"}}]}");
        assert_eq!((s.text.as_str(), s.ended, e), ("", false, None));
    }
}
