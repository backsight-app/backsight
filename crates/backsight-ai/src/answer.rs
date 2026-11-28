//! What comes back is only data, checked strictly: thinking text removed, JSON only, times inside
//! the video, lengths in range (just the moment is widened), scores 0-100, titles cleaned (they become file names and are shown
//! as text), overlaps removed.

use crate::{Ask, Error, Pick, Said};
use serde::Deserialize;

/// The largest answer read.
pub const MOST_BYTES: usize = 1024 * 1024;
/// A pick shorter or longer than these is dropped (a short is at most 3 minutes); one from
/// [`MOMENT_MS`] to the shortest short is widened first.
const SHORTEST_MS: u64 = 5_000;
/// Under this a pick is no moment (`0`-`0`, or minutes written as seconds): dropped.
const MOMENT_MS: u64 = 1_000;
const LONGEST_MS: u64 = 180_000;
const MOST_PICKS: usize = 50;
const TITLE_CHARS: usize = 100;
const DESCRIPTION_CHARS: usize = 500;
const WHY_CHARS: usize = 200;
/// A hook shorter than this many words could match anywhere, so it is ignored. In scripts without
/// spaces a letter counts as a word (see `words`), so they need more.
const HOOK_WORDS_LEAST: usize = 3;
const HOOK_LETTERS_LEAST: usize = 6;
const HOOK_CHARS: usize = 300;

#[derive(Deserialize)]
struct Raw {
    picks: Vec<RawPick>,
}

#[derive(Deserialize)]
struct RawPick {
    start_s: f64,
    end_s: f64,
    score: f64,
    title: String,
    #[serde(default)]
    description: String,
    #[serde(default)]
    why: String,
    /// Any JSON: only a string is used (the helper's text is untrusted).
    #[serde(default)]
    hook: serde_json::Value,
}

/// The checked picks in `text`. Picks that break a rule are dropped; an answer that isn't the JSON
/// asked for, or whose picks all break a rule, is [`Error::BadAnswer`].
pub fn parse(text: &str, ask: &Ask) -> Result<Vec<Pick>, Error> {
    if text.len() > MOST_BYTES {
        return Err(Error::TooBig);
    }
    let json = object(&without_thinking(text)).ok_or(Error::BadAnswer)?.to_owned();
    let raw: Raw = serde_json::from_str(&json).map_err(|_| Error::BadAnswer)?;
    let given = raw.picks.len();
    let picks: Vec<Pick> = raw.picks.into_iter().take(MOST_PICKS).filter_map(|p| check(p, ask)).collect();
    if given > 0 && picks.is_empty() {
        return Err(Error::BadAnswer);
    }
    Ok(picks)
}

fn check(p: RawPick, ask: &Ask) -> Option<Pick> {
    let duration_ms = ask.duration_ms;
    let ms = |s: f64| (s.is_finite() && s >= 0.0).then(|| (s * 1000.0).round() as u64);
    let (mut start_ms, mut end_ms) = (ms(p.start_s)?, ms(p.end_s)?);
    // A second past the end is rounding; more is a made-up time.
    if end_ms > duration_ms && end_ms - duration_ms <= 1_000 {
        end_ms = duration_ms;
    }
    let mut length = end_ms.checked_sub(start_ms)?;
    // shortcut: minutes written as seconds (1.10-2.20 for 1:10-2:20) under 1 s apart are dropped, longer
    // ones are widened near the start, upgrade to checking the whole answer if a model is seen doing it.
    // Small models often give just the moment (3 s): widen it to the asked length, starting on
    // the sentence nearest the centred start that keeps the moment inside.
    let shortest = shortest_short_ms();
    if (MOMENT_MS..shortest).contains(&length) && end_ms <= duration_ms {
        let want = ask.length_ms.clamp(shortest, LONGEST_MS).min(duration_ms);
        let centred = (start_ms + length / 2).saturating_sub(want / 2).min(duration_ms - want);
        let fits = |s: &u64| *s <= start_ms && s + want >= end_ms && s + want <= duration_ms;
        let sentence = ask.said.iter().map(|s| s.start_ms).filter(fits).min_by_key(|s| s.abs_diff(centred));
        start_ms = sentence.unwrap_or(centred);
        (end_ms, length) = (start_ms + want, want);
    }
    let score = p.score.is_finite().then_some(p.score).filter(|s| (0.0..=100.0).contains(s))?;
    let title = clean(&p.title, TITLE_CHARS);
    let valid = end_ms <= duration_ms && (SHORTEST_MS..=LONGEST_MS).contains(&length) && !title.is_empty();
    valid.then(|| Pick {
        start_ms: p.hook.as_str().map_or(start_ms, |h| hook_start(&clean(h, HOOK_CHARS), start_ms, end_ms, ask)),
        end_ms,
        score: score.round() as u32,
        title,
        description: clean(&p.description, DESCRIPTION_CHARS),
        why: clean(&p.why, WHY_CHARS),
    })
}

/// Where the pick starts once its hook is known: the start of the sentence (a piece of `said`)
/// that holds the hook's words, found by its words alone (case, punctuation and the spaces between
/// aside), when that sentence starts inside the pick, after `start_ms`, and leaves a pick at least
/// as long as the shortest short, and no marker or highlight inside the pick is left out. Anything
/// else (a hook too short to be sure of, one that isn't said inside the pick) leaves `start_ms`.
/// A sentence cut in two pieces counts from its first.
pub fn hook_start(hook: &str, start_ms: u64, end_ms: u64, ask: &Ask) -> u64 {
    let want = words(hook);
    let least = if want.iter().any(|w| w.chars().all(unspaced)) { HOOK_LETTERS_LEAST } else { HOOK_WORDS_LEAST };
    if want.len() < least {
        return start_ms;
    }
    let mut inside: Vec<&Said> = ask.said.iter().filter(|s| (start_ms..end_ms).contains(&s.start_ms)).collect();
    inside.sort_by_key(|s| s.start_ms);
    // The latest the start may move (anything at or after the end can't hold back a hook said inside): the first marker in the pick, the first highlight starting in
    // it, and the end of one running into it. A highlight starting with the pick (the helper often
    // copies its edges) still lets the hook move the start inside it.
    let markers = ask.markers_ms.iter().copied().filter(|&t| t >= start_ms);
    let highlights = ask.candidates.iter().filter_map(|c| match c.start_ms {
        s if s > start_ms => Some(s),
        s if s < start_ms && c.end_ms > start_ms => Some(c.end_ms),
        _ => None,
    });
    let moment = markers.chain(highlights).min().unwrap_or(u64::MAX);
    let has = |text: String| words(&text).windows(want.len()).any(|w| w == want.as_slice());
    let single = inside.iter().find(|s| has(s.text.clone()));
    let paired = || inside.windows(2).find(|w| has(format!("{} {}", w[0].text, w[1].text))).map(|w| &w[0]);
    match single.or_else(paired) {
        Some(s) if s.start_ms > start_ms && end_ms - s.start_ms >= shortest_short_ms() && s.start_ms <= moment => {
            s.start_ms
        }
        _ => start_ms,
    }
}

/// `text`'s words, lower case. In scripts written without spaces (Chinese, Japanese, Thai) each
/// letter counts as a word, so a hook in them can be long enough to trust.
fn words(text: &str) -> Vec<String> {
    let mut out = vec![String::new()];
    for c in text.chars().flat_map(char::to_lowercase) {
        if unspaced(c) {
            out.extend([c.to_string(), String::new()]);
        } else if c.is_alphanumeric() {
            out.last_mut().expect("never empty").push(c);
        } else {
            out.push(String::new());
        }
    }
    out.retain(|w| !w.is_empty());
    out
}

/// A letter of a script written without spaces between words.
fn unspaced(c: char) -> bool {
    matches!(c as u32, 0x0E00..=0x0E7F | 0x3040..=0x30FF | 0x3400..=0x4DBF | 0x4E00..=0x9FFF)
}

/// `content/encoders.json`, read once.
pub fn encoders_json() -> &'static serde_json::Value {
    static CONTENT: std::sync::OnceLock<serde_json::Value> = std::sync::OnceLock::new();
    CONTENT.get_or_init(|| serde_json::from_str(include_str!("../../../content/encoders.json")).unwrap_or_default())
}

/// The shortest and longest short in seconds: `limits.shortLength` in `content/encoders.json`.
pub fn short_length_s() -> (u64, u64) {
    let l = &encoders_json()["limits"]["shortLength"];
    (l["min"].as_u64().unwrap_or(15), l["max"].as_u64().unwrap_or(180))
}

fn shortest_short_ms() -> u64 {
    short_length_s().0 * 1000
}

/// `text` without `<think>…</think>` (and `<thinking>`) parts, which local reasoning models put
/// in the answer; an unclosed one runs to the end.
pub fn without_thinking(text: &str) -> String {
    let mut out = String::new();
    let mut rest = text;
    // One search per round from where the last one stopped, so many tags stay quick.
    while let Some(at) = rest.find("<think") {
        out.push_str(&rest[..at]);
        let after = &rest[at + "<think".len()..];
        let close = if after.starts_with('>') {
            "</think>"
        } else if after.starts_with("ing>") {
            "</thinking>"
        } else {
            out.push_str("<think");
            rest = after;
            continue;
        };
        match after.find(close) {
            Some(end) => rest = &after[end + close.len()..],
            None => return out,
        }
    }
    out.push_str(rest);
    out
}

/// The outermost `{…}` in `text` (models sometimes wrap it in ``` fences or a sentence).
fn object(text: &str) -> Option<&str> {
    let (start, end) = (text.find('{')?, text.rfind('}')?);
    (start < end).then(|| &text[start..=end])
}

/// Text from the helper made plain: no control or invisible characters, no markdown marks or
/// hashtags at the ends, no wrapping quotes, one space between words, at most `most` characters
/// (cut at a word).
pub fn clean(text: &str, most: usize) -> String {
    let kept: String = text
        .chars()
        .map(|c| if c.is_whitespace() { ' ' } else { c })
        .filter(|c| {
            !c.is_control() && !matches!(u32::from(*c), 0x200B..=0x200F | 0x202A..=0x202E | 0x2060..=0x206F | 0xFEFF)
        })
        .collect();
    let joined = kept.split(' ').filter(|w| !w.is_empty() && !w.starts_with('#')).collect::<Vec<_>>().join(" ");
    let marks = |c: char| matches!(c, '"' | '\'' | '*' | '`' | '“' | '”' | ' ');
    let mut t = joined.trim_matches(marks);
    for label in ["Title:", "title:", "Description:", "Why:"] {
        t = t.strip_prefix(label).unwrap_or(t);
    }
    let t = t.trim_matches(marks);
    if t.chars().count() <= most {
        return t.to_owned();
    }
    let cut: String = t.chars().take(most).collect();
    match cut.rfind(' ') {
        Some(i) if i > most / 2 => cut[..i].trim_end_matches([',', ';', ':', '-']).to_owned(),
        _ => cut,
    }
}

/// `picks` best first, without one overlapping a better one by more than half, at most `most`.
pub fn tidy(mut picks: Vec<Pick>, most: usize) -> Vec<Pick> {
    picks.sort_by(|a, b| b.score.cmp(&a.score).then(a.start_ms.cmp(&b.start_ms)));
    let mut out: Vec<Pick> = Vec::new();
    for p in picks {
        let clash = out.iter().any(|o| {
            let shared = o.end_ms.min(p.end_ms).saturating_sub(o.start_ms.max(p.start_ms));
            shared * 2 > (o.end_ms - o.start_ms).min(p.end_ms - p.start_ms)
        });
        if !clash && out.len() < most {
            out.push(p);
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Candidate;

    fn ask() -> Ask {
        Ask { duration_ms: 600_000, most: 5, ..Ask::default() }
    }

    const GOOD: &str = r#"{"picks":[{"start_s":40,"end_s":70,"score":91,"title":"1v3 clutch","description":"Alone on B.","why":"You calmly clutch a 1v3"}]}"#;

    #[test]
    fn a_good_answer_is_read() {
        let p = parse(GOOD, &ask()).unwrap();
        assert_eq!(
            p,
            [Pick {
                start_ms: 40_000,
                end_ms: 70_000,
                score: 91,
                title: "1v3 clutch".into(),
                description: "Alone on B.".into(),
                why: "You calmly clutch a 1v3".into()
            }]
        );
        assert_eq!(parse(r#"{"picks":[]}"#, &ask()).unwrap(), [], "nothing worth it is an answer");
    }

    #[test]
    fn thinking_and_wrapping_are_removed() {
        let t = format!("<think>Let me see {{\"picks\": []}} hmm</think>\n```json\n{GOOD}\n```");
        assert_eq!(parse(&t, &ask()).unwrap().len(), 1);
        assert_eq!(without_thinking("a<think>x</think>b<thinking>y</thinking>c"), "abc");
        assert_eq!(without_thinking("a<think>never closed {\"picks\":[]}"), "a");
        assert_eq!(without_thinking("a<thinker>b<think>c</think>d"), "a<thinker>bd", "not a tag: kept");
        let many = "<think>x</think>".repeat(MOST_BYTES / 16);
        let started = std::time::Instant::now();
        assert_eq!(without_thinking(&format!("{many}ok")), "ok");
        assert_eq!(without_thinking(&"<thinker>".repeat(MOST_BYTES / 9)).len(), MOST_BYTES / 9 * 9);
        assert!(started.elapsed() < std::time::Duration::from_secs(2), "1 MB of tags: {:?}", started.elapsed());
        assert_eq!(short_length_s(), (15, 180), "limits.shortLength in content/encoders.json");
        assert!(parse("<think>no answer</think>", &ask()).is_err());
        assert_eq!(parse(&format!("Here you go: {GOOD} Enjoy!"), &ask()).unwrap().len(), 1);
    }

    #[test]
    fn broken_answers_are_bad() {
        for bad in ["", "no json", "{", r#"{"picks": "x"}"#, r#"{"pics":[]}"#, "[1,2]", r#"{"picks":[{"start_s":1}]}"#]
        {
            assert_eq!(parse(bad, &ask()), Err(Error::BadAnswer), "{bad}");
        }
        assert_eq!(parse(&" ".repeat(MOST_BYTES + 1), &ask()), Err(Error::TooBig));
    }

    #[test]
    fn picks_breaking_a_rule_are_dropped() {
        let pick = |s: f64, e: f64, score: f64| {
            format!(r#"{{"start_s":{s},"end_s":{e},"score":{score},"title":"t","description":"","why":""}}"#)
        };
        let mut list = vec![pick(10.0, 40.0, 50.0)];
        list.extend([
            pick(-1.0, 20.0, 50.0),   // before the start
            pick(590.0, 620.0, 50.0), // past the end
            pick(30.0, 20.0, 50.0),   // backwards
            pick(0.0, 400.0, 50.0),   // too long for a short
            pick(10.0, 40.0, 101.0),  // score out of range
            pick(10.0, 40.0, -3.0),
        ]);
        let got = parse(&format!(r#"{{"picks":[{}]}}"#, list.join(",")), &ask()).unwrap();
        assert_eq!(got.len(), 1);
        let at_end = parse(&format!(r#"{{"picks":[{}]}}"#, pick(570.0, 600.4, 10.0)), &ask()).unwrap();
        assert_eq!(at_end[0].end_ms, 600_000, "rounding past the end is kept at the end");
        let one = |s: f64, e: f64| format!(r#"{{"picks":[{}]}}"#, pick(s, e, 9.0));
        let moment = |s: f64, e: f64, ask: &Ask| {
            let p = &parse(&one(s, e), ask).unwrap()[0];
            (p.start_ms, p.end_ms)
        };
        let wanted = Ask { length_ms: 30_000, ..ask() };
        assert_eq!(moment(58.0, 61.0, &wanted), (44_500, 74_500), "just the moment: widened around it");
        assert_eq!(moment(50.0, 60.0, &wanted), (40_000, 70_000), "under the shortest short (15 s) too");
        assert_eq!(moment(1.0, 2.0, &wanted), (0, 30_000), "kept inside the video");
        assert_eq!(moment(598.0, 600.5, &wanted), (570_000, 600_000), "rounded to the end, then widened");
        assert_eq!(moment(10.0, 12.0, &ask()), (3_500, 18_500), "no length asked: the shortest short");
        let talk = Ask { said: said(), ..wanted.clone() };
        assert_eq!(moment(58.0, 61.0, &talk), (41_000, 71_000), "starts on the nearest sentence");
        assert_eq!(moment(38.5, 41.0, &talk), (38_000, 68_000), "a sentence before the moment only");
        let only = |start_ms: u64| Ask {
            said: vec![Said { start_ms, end_ms: start_ms + 3_000, text: "x".into() }],
            ..wanted.clone()
        };
        assert_eq!(moment(58.0, 61.0, &only(20_000)), (44_500, 74_500), "a sentence too early leaves the moment out");
        assert_eq!(moment(595.0, 598.0, &only(575_000)), (570_000, 600_000), "nor one that runs past the end");
        assert_eq!(moment(58.0, 61.0, &only(31_000)), (31_000, 61_000), "the earliest that keeps it in");
        let later = Ask { said: vec![Said { start_ms: 59_000, end_ms: 62_000, text: "x".into() }], ..wanted.clone() };
        assert_eq!(moment(58.0, 61.0, &later), (44_500, 74_500), "never a sentence that cuts the moment's start");
        for no_moment in [one(1.0, 1.0), one(1.12, 1.30), one(0.0, 0.0)] {
            assert_eq!(parse(&no_moment, &wanted), Err(Error::BadAnswer), "{no_moment}: asked again");
        }
        let tiny = Ask { duration_ms: 4_000, ..wanted };
        assert_eq!(parse(&one(1.0, 2.0), &tiny), Err(Error::BadAnswer), "a video under 5 s has no short");
        assert_eq!(
            parse(&format!(r#"{{"picks":[{}]}}"#, pick(0.0, 900.0, 5.0)), &ask()),
            Err(Error::BadAnswer),
            "all wrong"
        );
    }

    fn said() -> Vec<Said> {
        let s = |start_ms, text: &str| Said { start_ms, end_ms: start_ms + 3_000, text: text.into() };
        vec![
            s(38_000, "Before the pick, I knew it."),
            s(41_000, "Okay so we are alone on B."),
            s(50_000, "You will not believe what happens next."),
            s(55_000, "Three of them, I'm alone"),
            s(58_000, "and it works!"),
        ]
    }

    fn hooked(hook: &str, start_s: u32, end_s: u32) -> u64 {
        let ask = Ask { said: said(), ..ask() };
        let json = serde_json::json!({ "picks": [{ "start_s": start_s, "end_s": end_s, "score": 80, "title": "t",
            "description": "", "why": "", "hook": hook }] });
        parse(&json.to_string(), &ask).unwrap()[0].start_ms
    }

    #[test]
    fn a_hook_said_inside_the_pick_moves_the_start_to_its_sentence() {
        assert_eq!(hooked("You will not believe what happens next.", 40, 80), 50_000);
        assert_eq!(hooked("you WILL not believe what happens... next", 40, 80), 50_000, "case and marks don't matter");
        assert_eq!(hooked("Three of them, I'm alone and it works", 40, 80), 55_000, "a sentence in two pieces");
        assert_eq!(hooked("what happens next", 40, 80), 50_000, "part of a sentence");
    }

    #[test]
    fn a_hook_that_cannot_be_trusted_changes_nothing() {
        for hook in ["", "yes", "Words that nobody said anywhere", "Before the pick, I knew it."] {
            assert_eq!(hooked(hook, 40, 80), 40_000, "{hook}");
        }
        // Said, but in the first 15 s of the pick's end: the short would be too short.
        assert_eq!(hooked("Three of them, I'm alone", 40, 66), 40_000);
        // Said at the very start: already there.
        assert_eq!(hooked("Okay so we are alone on B.", 41, 80), 41_000);
        // Missing, a number or a list are no hook, and the pick stays.
        for hook in [r#""hook":7"#, r#""hook":null"#, r#""hook":["a","b","c"]"#, r#""hook":{"x":1}"#, r#""x":0"#] {
            let text = format!(
                r#"{{"picks":[{{"start_s":40,"end_s":80,"score":80,"title":"t",{hook},"description":"","why":""}}]}}"#
            );
            assert_eq!(parse(&text, &Ask { said: said(), ..ask() }).unwrap()[0].start_ms, 40_000, "{hook}");
        }
    }

    #[test]
    fn a_hook_never_cuts_off_a_marker_or_highlight_inside_the_pick() {
        let hook = "You will not believe what happens next.";
        let with =
            |markers_ms: Vec<u64>, candidates: Vec<Candidate>| Ask { said: said(), markers_ms, candidates, ..ask() };
        let at = |a: &Ask| hook_start(hook, 40_000, 80_000, a);
        assert_eq!(at(&with(vec![45_000], vec![])), 40_000, "a marker before the hook");
        let c = Candidate { start_ms: 44_000, end_ms: 60_000, score: 50, reasons: vec![] };
        assert_eq!(at(&with(vec![], vec![c])), 40_000, "a highlight before the hook");
        assert_eq!(at(&with(vec![30_000, 52_000], vec![])), 50_000, "moments outside or after it don't matter");
        assert_eq!(at(&with(vec![40_000], vec![])), 40_000, "a marker right at the start");
        let running = Candidate { start_ms: 30_000, end_ms: 48_000, score: 50, reasons: vec![] };
        assert_eq!(at(&with(vec![], vec![running])), 40_000, "a highlight running into the pick");
        let copied = Candidate { start_ms: 40_000, end_ms: 60_000, score: 50, reasons: vec![] };
        assert_eq!(at(&with(vec![], vec![copied])), 50_000, "a highlight the pick copied");
    }

    #[test]
    fn a_hook_in_a_language_without_spaces_counts_its_letters() {
        let s = |start_ms, text: &str| Said { start_ms, end_ms: start_ms + 3_000, text: text.into() };
        let ask = Ask {
            said: vec![s(41_000, "よし行こう。"), s(50_000, "信じられないことが起きた！")], ..ask()
        };
        assert_eq!(hook_start("信じられない", 40_000, 80_000, &ask), 50_000);
        assert_eq!(hook_start("信じられ", 40_000, 80_000, &ask), 40_000, "4 letters are too few to trust");
        assert_eq!(words("No way, 信じ"), ["no", "way", "信", "じ"]);
    }

    #[test]
    fn titles_are_cleaned() {
        assert_eq!(clean("  \"Title: Insane  1v3\tclutch!\" #fyp #gaming ", 100), "Insane 1v3 clutch!");
        assert_eq!(clean("**Big\u{202E} play**\n", 100), "Big play");
        assert_eq!(clean("one two three four five", 12), "one two");
        assert_eq!(clean("abcdefghijklmnop", 5), "abcde");
        assert_eq!(clean("\u{7}\u{0}", 10), "");
        assert_eq!(clean("勝った 勝った", 100), "勝った 勝った");
    }

    #[test]
    fn overlaps_go_and_the_best_stay() {
        let p = |start_ms, score| Pick {
            start_ms,
            end_ms: start_ms + 30_000,
            score,
            title: "t".into(),
            description: String::new(),
            why: String::new(),
        };
        let got = tidy(vec![p(0, 50), p(10_000, 90), p(100_000, 70), p(20_000, 60)], 5);
        assert_eq!(got.iter().map(|p| (p.start_ms, p.score)).collect::<Vec<_>>(), [(10_000, 90), (100_000, 70)]);
        assert_eq!(tidy(vec![p(0, 1), p(50_000, 2), p(100_000, 3)], 2).len(), 2);
    }

    #[test]
    fn the_short_lengths_come_from_content() {
        // The fallbacks match today's content, so check the file itself was read.
        assert_eq!(encoders_json()["limits"]["shortLength"]["min"], 15);
        assert_eq!(short_length_s(), (15, 180));
    }

    /// The exact edges of each rule (found by mutation testing).
    #[test]
    fn rules_hold_at_their_edges() {
        let padded = GOOD.to_owned() + &" ".repeat(MOST_BYTES - GOOD.len());
        assert_eq!(parse(&padded, &ask()).unwrap().len(), 1, "exactly the largest answer is read");
        assert!(matches!(parse(&format!("{padded} "), &ask()), Err(Error::TooBig)));

        let hook = "You will not believe what happens next.";
        let with =
            |markers_ms: Vec<u64>, candidates: Vec<Candidate>| Ask { said: said(), markers_ms, candidates, ..ask() };
        let at = |a: &Ask, end_ms| hook_start(hook, 40_000, end_ms, a);
        let c = |start_ms, end_ms| Candidate { start_ms, end_ms, score: 50, reasons: vec![] };
        assert_eq!(at(&with(vec![80_000], vec![]), 80_000), 50_000, "a marker at the pick's end is outside it");
        assert_eq!(at(&with(vec![50_000], vec![]), 80_000), 50_000, "a marker on the hook's sentence stays in");
        assert_eq!(at(&with(vec![], vec![c(80_000, 90_000)]), 80_000), 50_000, "a highlight starting at the end");
        assert_eq!(at(&with(vec![], vec![c(30_000, 40_000)]), 80_000), 50_000, "a highlight ending at the start");
        assert_eq!(at(&with(vec![], vec![]), 65_000), 50_000, "exactly the shortest short is left");

        assert_eq!(clean("abcd efghij", 8), "abcd efg", "a word break at half the length is too early");

        let p = |start_ms, length, score| Pick {
            start_ms,
            end_ms: start_ms + length,
            score,
            title: "t".into(),
            description: String::new(),
            why: String::new(),
        };
        assert_eq!(tidy(vec![p(10_000, 30_000, 90), p(25_000, 30_000, 50)], 5).len(), 2, "half shared is kept");
        assert_eq!(tidy(vec![p(10_000, 30_000, 90), p(20_000, 60_000, 50)], 5).len(), 1, "shorter better one");
        assert_eq!(tidy(vec![p(0, 60_000, 90), p(40_000, 30_000, 50)], 5).len(), 1, "shorter worse one");
    }

    /// Property-style: no answer text, however strange, panics or gives a pick outside the rules.
    #[test]
    fn any_answer_is_safe() {
        let mut seed = 0x2545_F491_4F6C_DD1Du64;
        let mut next = || {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            seed
        };
        let parts = [
            "{",
            "}",
            "\"picks\"",
            ":",
            "[",
            "]",
            ",",
            "\"start_s\"",
            "\"end_s\"",
            "\"score\"",
            "\"title\"",
            "\"description\"",
            "\"why\"",
            "1e308",
            "-0",
            "NaN",
            "12.5",
            "40",
            "\"x\"",
            "<think>",
            "</think>",
            "\u{0}",
            "勝",
            "null",
        ];
        for _ in 0..20_000 {
            let n = (next() % 40) as usize;
            let text: String = (0..n).map(|_| parts[(next() % parts.len() as u64) as usize]).collect();
            for ask in [ask(), Ask { length_ms: 30_000, said: said(), ..ask() }] {
                for p in parse(&text, &ask).unwrap_or_default() {
                    let length = p.end_ms - p.start_ms;
                    assert!(p.end_ms <= 600_000 && length >= SHORTEST_MS && p.score <= 100, "{text}");
                    assert!(length >= shortest_short_ms(), "{text}");
                    assert!(!p.title.is_empty() && p.title.chars().count() <= TITLE_CHARS);
                }
            }
        }
        let good = format!(
            r#"{{"picks":[{}]}}"#,
            ["{\"start_s\":1,\"end_s\":20,\"score\":5,\"title\":\"a\",\"description\":\"\",\"why\":\"\"}"; 80]
                .join(",")
        );
        assert!(parse(&good, &ask()).unwrap().len() <= MOST_PICKS);
    }
}
