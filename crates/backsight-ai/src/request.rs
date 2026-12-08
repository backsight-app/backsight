//! What is sent: Backsight's own wording of the question, the game's name, markers, its own picks
//! and the words said, as JSON, in 20-minute pieces that overlap by a minute (or a short's length,
//! when longer). Also what **See what's sent** shows.

use crate::{Ask, Candidate, Kind, Provider, Said, messages, ollama, openai};
use serde_json::{Value, json};

/// A long recording is asked about in pieces this long.
pub const PIECE_MS: u64 = 20 * 60_000;
/// Each piece reads on at least this far into the next, and at least a short's length, so a moment
/// at a boundary is whole in one of them (the same moment picked twice is one pick:
/// [`crate::answer::tidy`]).
pub const OVERLAP_MS: u64 = 60_000;

/// The instructions, the same for every piece.
pub const SYSTEM: &str = "You help pick highlights from a long gameplay or talk video for short vertical videos \
(YouTube Shorts, TikTok, Reels). You get the words said with their times in seconds, the times the player marked, \
and the moments a sound check found (loud fights, shouting). Pick the best moments in the part you are given: \
funny, exciting, surprising or well said, including quiet ones where something good is said. Each pick starts \
on a full sentence and lasts about the length asked. Lines said by characters in the game (announcers, hero \
or agent voice lines, cutscenes) are not the player: never pick a moment or a hook for them. When you are told \
what kind of video it is, pick what suits it. For each give a short catchy title (at most 60 characters, \
no hashtags, no emoji), a one or two sentence description to paste under the video, a score from 0 to 100, and \
why it's good in one plain sentence, and a hook: the one sentence from the words said, copied exactly, that is said \
inside the pick and would make someone stop scrolling in the first 3 seconds (an empty string when none does). \
Answer with JSON only: {\"picks\": [{\"start_s\": number, \"end_s\": number, \
\"score\": integer, \"title\": string, \"description\": string, \"why\": string, \"hook\": string}]}. Use an empty \
list when nothing is worth it.";

/// One question: the part of the video it covers and the text sent.
#[derive(Debug, Clone, PartialEq)]
pub struct Piece {
    pub start_ms: u64,
    pub end_ms: u64,
    pub system: &'static str,
    /// The JSON the helper reads.
    pub user: String,
    /// The longest piece of the same ask, in characters (system and user): Ollama sizes the
    /// model's memory once for all, as a new size loads the model again (half a minute or more).
    pub longest: usize,
}

/// The parts of the video asked about: one starting every [`PIECE_MS`], each reading on
/// [`OVERLAP_MS`] or the asked length, whichever is longer (the last one to the end).
fn spans(ask: &Ask) -> Vec<(u64, u64)> {
    let overlap = OVERLAP_MS.max(ask.length_ms);
    let mut out = Vec::new();
    let mut start = 0;
    loop {
        let end = (start + PIECE_MS + overlap).min(ask.duration_ms);
        out.push((start, end));
        if end >= ask.duration_ms {
            return out;
        }
        start += PIECE_MS;
    }
}

/// Whether something starting at `at` is in the span `start..end` of a video `duration` long.
fn inside((start, end): (u64, u64), duration: u64, at: u64) -> bool {
    at >= start && (at < end || end == duration)
}

/// The question in pieces ([`spans`]), each with only its own words, markers and picks.
pub fn pieces(ask: &Ask) -> Vec<Piece> {
    pieces_of(ask, &ask.video_kind)
}

/// [`pieces`] of a video of `kind` (what the user said it is, in words: "a first-person shooter
/// game"; `videoKinds` in `content/encoders.json`); empty says nothing.
pub fn pieces_of(ask: &Ask, kind: &str) -> Vec<Piece> {
    let mut out = Vec::new();
    for (start, end) in spans(ask) {
        let inside = |at: u64| inside((start, end), ask.duration_ms, at);
        let said: Vec<&Said> = ask.said.iter().filter(|w| inside(w.start_ms)).collect();
        let candidates: Vec<&Candidate> = ask.candidates.iter().filter(|c| inside(c.start_ms)).collect();
        let markers: Vec<f64> = ask.markers_ms.iter().filter(|m| inside(**m)).map(|m| secs(*m)).collect();
        // A piece with nothing in it isn't worth asking (nor paying for).
        if !said.is_empty() || !candidates.is_empty() || !markers.is_empty() {
            let mut user = json!({
                "game": ask.game,
                "video_length_s": secs(ask.duration_ms),
                "this_part": { "from_s": secs(start), "to_s": secs(end) },
                "wanted": { "at_most": ask.most, "length_s": secs(ask.length_ms) },
                "markers_s": markers,
                "sound_check_picks": candidates.iter().map(|c| json!({
                    "from_s": secs(c.start_ms), "to_s": secs(c.end_ms), "score": c.score, "why": c.reasons.join(", "),
                })).collect::<Vec<_>>(),
                "words": said.iter().map(|w| json!([secs(w.start_ms), secs(w.end_ms), w.text])).collect::<Vec<_>>(),
            });
            if !kind.trim().is_empty() {
                user["video_kind"] = json!(kind.trim());
            }
            if !ask.known.trim().is_empty() {
                user["known_from_earlier_videos"] = json!(ask.known.trim());
            }
            let user = user.to_string();
            out.push(Piece { start_ms: start, end_ms: end, system: SYSTEM, longest: 0, user });
        }
    }
    let longest = out.iter().map(|p| p.system.len() + p.user.len()).max().unwrap_or(0);
    out.iter_mut().for_each(|p| p.longest = longest);
    out
}

/// Milliseconds as seconds with one decimal.
fn secs(ms: u64) -> f64 {
    (ms / 100) as f64 / 10.0
}

/// How many words are sent, for "about 6,000 words" before asking an online service: those in an
/// overlap count twice, as they are sent twice; so does the note of what was learned, once per piece.
pub fn words(ask: &Ask) -> usize {
    let spans = spans(ask);
    let times = |at: u64| spans.iter().filter(|s| inside(**s, ask.duration_ms, at)).count();
    let said: usize = ask.said.iter().map(|s| s.text.split_whitespace().count() * times(s.start_ms)).sum();
    let note = ask.known.split_whitespace().count();
    said + if note == 0 { 0 } else { note * pieces_of(ask, "").len() }
}

/// The answer's shape. Strict: every field required, nothing else allowed (what OpenAI's strict
/// mode needs; the others accept it too).
pub fn schema() -> Value {
    json!({
        "type": "object",
        "additionalProperties": false,
        "required": ["picks"],
        "properties": {
            "picks": {
                "type": "array",
                "items": {
                    "type": "object",
                    "additionalProperties": false,
                    "required": ["start_s", "end_s", "score", "title", "description", "why", "hook"],
                    "properties": {
                        "start_s": { "type": "number" },
                        "end_s": { "type": "number" },
                        "score": { "type": "integer" },
                        "title": { "type": "string" },
                        "description": { "type": "string" },
                        "why": { "type": "string" },
                        "hook": { "type": "string" }
                    }
                }
            }
        }
    })
}

/// The request body for `piece` in `provider`'s own form. Never a `temperature` (reasoning models
/// refuse it) nor a key (that travels in a header).
pub fn body(provider: &Provider, model: &str, piece: &Piece) -> Value {
    match provider.kind {
        Kind::Openai => openai::body(provider, model, piece),
        Kind::Ollama => ollama::body(model, piece),
        Kind::Messages => messages::body(model, piece),
    }
}

/// **See what's sent**: where it goes and each piece's body, exactly as sent, with the key left out.
pub fn preview(provider: &Provider, model: &str, address: &str, ask: &Ask) -> String {
    let address = if address.trim().is_empty() { provider.address.as_str() } else { address.trim() };
    let mut out = format!(
        "To: {} ({address})\nWords said: about {}\nYour key travels in a header, never in this text.\n",
        provider.name,
        words(ask)
    );
    for p in pieces(ask) {
        let body = serde_json::to_string_pretty(&body(provider, model, &p)).unwrap_or_default();
        out.push_str(&format!("\n{body}\n"));
    }
    out
}

/// A made-up note of what was learned, for **See what's sent**.
pub const SAMPLE_NOTE: &str =
    "Names often said in this game: Jett, Sova. Lines the game itself says, not the player: \"spike planted\".";

/// A made-up ask for **Test** and for **See what's sent** before any video was searched.
pub fn sample() -> Ask {
    let s = |start_ms: u64, text: &str| Said { start_ms, end_ms: start_ms + 3_000, text: text.into() };
    Ask {
        game: Some("Valorant".into()),
        duration_ms: 120_000,
        length_ms: 30_000,
        most: 2,
        markers_ms: vec![62_000],
        candidates: vec![Candidate {
            start_ms: 40_000,
            end_ms: 70_000,
            score: 100,
            reasons: vec!["You set a marker".into(), "Loud fight".into()],
        }],
        said: vec![
            s(10_000, "Okay, last round, we need this one."),
            s(45_000, "Three of them on B, I'm alone."),
            s(58_000, "One down. Two. No way, that's all three!"),
            s(90_000, "Good game everyone, thanks for watching."),
        ],
        video_kind: String::new(),
        known: String::new(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::provider;

    fn long(minutes: u64) -> Ask {
        let said = (0..minutes * 6).map(|i| Said {
            start_ms: i * 10_000,
            end_ms: i * 10_000 + 2_000,
            text: format!("word {i}"),
        });
        Ask { duration_ms: minutes * 60_000, length_ms: 30_000, most: 10, said: said.collect(), ..sample() }
    }

    #[test]
    fn long_transcripts_are_split_into_20_minute_pieces_that_overlap_by_a_minute() {
        let ask = long(50);
        let p = pieces(&ask);
        assert_eq!(
            p.iter().map(|p| (p.start_ms, p.end_ms)).collect::<Vec<_>>(),
            [(0, 1_260_000), (1_200_000, 2_460_000), (2_400_000, 3_000_000)]
        );
        let sent: usize = p.iter().map(|p| p.user.matches("\"word ").count()).sum();
        assert_eq!(sent, 300 + 2 * 6, "every word sent once, those in the two overlaps twice");
        assert!(p[0].user.contains("\"word 125\"") && !p[0].user.contains("\"word 126\""), "a minute on");
        assert!(p[1].user.contains("\"word 120\"") && !p[1].user.contains("\"word 119\""));
        let ends = |minutes: u64| pieces(&long(minutes)).iter().map(|p| (p.start_ms, p.end_ms)).collect::<Vec<_>>();
        assert_eq!(ends(21), [(0, 1_260_000)], "the rest fits in the overlap: one piece");
        assert_eq!(ends(22), [(0, 1_260_000), (1_200_000, 1_320_000)]);
        assert_eq!(words(&ask), 2 * (300 + 2 * 6), "the size shown counts what is sent (2 per word)");
        // Shorts up to 3 minutes: the overlap is as long as one, so it fits whole.
        let three = pieces(&Ask { length_ms: 180_000, ..long(50) });
        let biggest = three.iter().map(|p| p.system.len() + p.user.len()).max().unwrap();
        assert!(three.iter().all(|p| p.longest == biggest), "one memory size for every part");
        assert_eq!(
            three.iter().map(|p| (p.start_ms, p.end_ms)).collect::<Vec<_>>()[..2],
            [(0, 1_380_000), (1_200_000, 2_580_000)]
        );
        assert!(p[0].user.contains("\"markers_s\":[62.0]") && p[1].user.contains("\"markers_s\":[]"));
        assert_eq!(
            pieces(&Ask { said: vec![], candidates: vec![], markers_ms: vec![], ..long(50) }),
            [],
            "nothing: nothing asked"
        );
        assert_eq!(pieces(&sample()).len(), 1);
    }

    #[test]
    fn the_kind_of_video_is_said_when_known_and_voice_lines_are_left_out() {
        assert!(SYSTEM.contains("voice lines") && SYSTEM.contains("not the player"));
        let told = pieces_of(&sample(), "a first-person shooter game");
        let user: Value = serde_json::from_str(&told[0].user).unwrap();
        assert_eq!(user["video_kind"], "a first-person shooter game");
        assert_eq!(user["game"], "Valorant");
        for nothing in ["", "  "] {
            let user: Value = serde_json::from_str(&pieces_of(&sample(), nothing)[0].user).unwrap();
            assert!(user.get("video_kind").is_none(), "nothing to say: no field");
        }
        assert_eq!(pieces(&sample()), pieces_of(&sample(), ""));
        let shooter = Ask { video_kind: "a first-person shooter game".into(), ..sample() };
        assert_eq!(pieces(&shooter), told, "the ask carries its kind");
    }

    #[test]
    fn what_was_learned_is_sent_only_when_there_is_some() {
        let before = pieces(&sample());
        // Today's question, to the byte, with nothing learned.
        assert!(!before[0].user.contains("known_from_earlier_videos"));
        assert_eq!(pieces(&Ask { known: " ".into(), ..sample() }), before);
        let note = "Lines the game itself says, not the player: \"spike planted\".";
        let told = pieces(&Ask { known: note.into(), ..sample() });
        let user: Value = serde_json::from_str(&told[0].user).unwrap();
        assert_eq!(user["known_from_earlier_videos"], note);
    }

    #[test]
    // That no path or user name is sent is checked where a real search builds the question
    // (`backsight-engine/src/highlights.rs`): `Ask` has no field that could hold one.
    fn the_request_never_holds_a_temperature_or_a_token_limit_it_doesnt_need() {
        for p in crate::providers() {
            let text = preview(&p, "some-model", "", &long(30));
            assert!(!text.contains("temperature") && !text.contains("max_completion_tokens"), "{}", p.id);
            assert!(
                !text.contains("max_tokens") || p.kind == Kind::Messages,
                "{}: only the Messages API needs max_tokens",
                p.id
            );
        }
    }

    #[test]
    fn each_kind_gets_its_own_body() {
        let piece = &pieces(&sample())[0];
        let o = body(&provider("openai").unwrap(), "m", piece);
        assert_eq!(o["response_format"]["json_schema"]["strict"], true);
        assert_eq!(o["messages"][0]["role"], "system");
        let g = body(&provider("groq").unwrap(), "m", piece);
        assert_eq!(g["response_format"]["type"], "json_object");
        let l = body(&provider("ollama").unwrap(), "m", piece);
        assert_eq!((l["stream"].clone(), l["think"].clone()), (json!(true), json!(false)));
        assert_eq!(
            (o["stream"].clone(), body(&provider("anthropic").unwrap(), "m", piece)["stream"].clone()),
            (json!(true), json!(true)),
            "every kind streams"
        );
        assert!(l["options"]["num_ctx"].as_u64().unwrap() >= 8192);
        assert!(l["format"]["properties"]["picks"].is_object());
        let a = body(&provider("anthropic").unwrap(), "m", piece);
        assert!(a["max_tokens"].as_u64().unwrap() > 0);
        assert_eq!(a["output_config"]["format"]["type"], "json_schema");
        assert_eq!(a["system"], SYSTEM);
    }

    /// Answers, per piece, the moment it sees at the 20-minute boundary (each a little differently).
    struct Boundary;

    impl crate::Helper for Boundary {
        fn ask(&self, piece: &Piece) -> Result<String, crate::Error> {
            let (from, to) = if piece.start_ms == 0 { (1_185, 1_215) } else { (1_200, 1_225) };
            Ok(format!(
                r#"{{"picks":[{{"start_s":{from},"end_s":{to},"score":80,"title":"Clutch","description":"","why":""}}]}}"#
            ))
        }

        fn models(&self) -> Result<Vec<String>, crate::Error> {
            Ok(Vec::new())
        }
    }

    #[test]
    fn a_moment_at_a_boundary_is_whole_in_one_piece_and_picked_once() {
        use crate::Helper;
        let ask = long(50);
        let p = pieces(&ask);
        let sees = |p: &Piece, s: u64| p.start_ms <= s * 1000 && s * 1000 < p.end_ms;
        assert!(sees(&p[0], 1_185) && sees(&p[0], 1_215), "the first piece holds the whole moment");
        let picks = Boundary.pick(&ask).unwrap();
        assert_eq!(picks.len(), 1, "the same moment from two pieces is one pick: {picks:?}");
        assert_eq!((picks[0].start_ms, picks[0].end_ms), (1_185_000, 1_215_000));
    }

    /// Answers the first piece; the others fail with its error. Counts the asks.
    struct Patchy(crate::Error, std::cell::Cell<usize>);

    impl crate::Helper for Patchy {
        fn ask(&self, piece: &Piece) -> Result<String, crate::Error> {
            self.1.set(self.1.get() + 1);
            if piece.start_ms == 0 { Boundary.ask(piece) } else { Err(self.0.clone()) }
        }

        fn models(&self) -> Result<Vec<String>, crate::Error> {
            Ok(Vec::new())
        }
    }

    #[test]
    fn picks_from_the_pieces_that_worked_are_kept() {
        use crate::{Error, Helper};
        let ask = long(70);
        let n = pieces(&ask).len();
        assert!(n >= 3, "{n} pieces");
        let bad = Patchy(Error::BadAnswer, Default::default());
        let (picks, failed) = bad.pick_some(&ask).unwrap();
        assert_eq!(
            (picks.len(), failed),
            (1, Some(Error::BadAnswer)),
            "the first piece's pick, and why the rest failed"
        );
        assert_eq!(bad.1.get(), 1 + (n - 1) * 2, "each bad piece asked once more, and every piece asked");
        let offline = Patchy(Error::Unreachable, Default::default());
        assert_eq!(offline.pick_some(&ask).unwrap().1, Some(Error::Unreachable));
        assert_eq!(offline.1.get(), 2, "offline: the pieces after it aren't asked");
        assert_eq!(offline.pick(&ask).map(|p| p.len()), Ok(1));
        struct Never;
        impl crate::Helper for Never {
            fn ask(&self, _: &Piece) -> Result<String, Error> {
                Err(Error::Slow)
            }
            fn models(&self) -> Result<Vec<String>, Error> {
                Ok(Vec::new())
            }
        }
        assert_eq!(Never.pick(&long(70)), Err(Error::Slow), "no piece worked: the error");
    }

    #[test]
    fn words_are_counted() {
        assert_eq!(words(&sample()), 28);
        let pieces = pieces(&long(50)).len();
        assert!(pieces > 1);
        let known = Ask { known: "spike planted is a voice line".into(), ..long(50) };
        assert_eq!(words(&known), words(&long(50)) + 6 * pieces, "the note goes with every piece");
    }

    #[test]
    fn a_piece_with_only_a_marker_or_only_a_highlight_is_still_asked() {
        let quiet = Ask { said: Vec::new(), markers_ms: Vec::new(), candidates: Vec::new(), ..long(50) };
        let starts = |ask: &Ask| pieces(ask).iter().map(|p| p.start_ms).collect::<Vec<_>>();
        assert_eq!(starts(&quiet), [0u64; 0], "nothing said or marked: nothing asked");
        assert_eq!(starts(&Ask { markers_ms: vec![2_500_000], ..quiet.clone() }), [2_400_000]);
        let c = Candidate { start_ms: 2_500_000, ..sample().candidates[0].clone() };
        assert_eq!(starts(&Ask { candidates: vec![c], ..quiet }), [2_400_000]);
    }

    #[test]
    fn whats_sent_names_the_place_and_holds_every_piece() {
        let p = provider("openai").unwrap();
        let shown = preview(&p, "m", "  ", &sample());
        assert!(shown.starts_with(&format!("To: {} ({})", p.name, p.address)), "blank address: the service's own");
        assert!(shown.contains("Words said: about 28") && shown.contains("Three of them on B"));
        assert!(preview(&p, "m", " http://x ", &sample()).contains("(http://x)"));
        assert_eq!(preview(&p, "m", "", &long(50)).matches("\"model\": \"m\"").count(), 3, "all 3 pieces");
    }
}
