//! Pure caption logic: joining the speech stretches Whisper reads, mapping its times back to the
//! clip, cleaning its segments into readable cues, and writing SubRip (`.srt`) text.

use backsight_encode::media::SPEECH_RATE;
use unicode_segmentation::UnicodeSegmentation;

const RATE: usize = SPEECH_RATE as usize;

/// A stretch of speech in the clip's audio, as sample indices at 16 kHz: `(start, end)`.
pub type Span = (usize, usize);

/// Silence put between joined speech stretches (whisper.cpp's own VAD uses 0.1 s too).
pub const GAP: usize = RATE / 10;

/// Longest caption line, in characters (the usual subtitle limit).
pub const LINE: usize = 42;

/// Segments Whisper itself thinks are probably not speech.
const NO_SPEECH: f32 = 0.6;
/// Lines of one segment that are this close in time are shown together.
const PAIR_GAP_MS: u64 = 500;
/// A cue stays up at most this long, and at least `MIN_MS` when the next one allows.
const MAX_MS: u64 = 6000;
const MIN_MS: u64 = 1000;

/// Phrases Whisper is known to invent on silence or noise; dropped when they are a whole segment.
const HALLUCINATIONS: &[&str] = &[
    "thanks for watching",
    "thank you for watching",
    "thank you so much for watching",
    "please subscribe",
    "subtitles by the amaraorg community",
    "you",
];

/// One piece of text Whisper heard, with times in milliseconds from the clip's start.
#[derive(Debug, Clone, PartialEq)]
pub struct Segment {
    pub start_ms: u64,
    pub end_ms: u64,
    pub text: String,
    /// Whisper's estimate that this is not speech at all (0 to 1).
    pub no_speech: f32,
}

/// One caption on screen: one or two lines.
#[derive(Debug, Clone, PartialEq)]
pub struct Cue {
    pub start_ms: u64,
    pub end_ms: u64,
    pub lines: Vec<String>,
}

/// The speech stretches of `audio` back to back with [`GAP`] of silence between, so Whisper
/// reads speech only (less work, and no invented words in the silence).
pub fn join_speech(audio: &[f32], spans: &[Span]) -> Vec<f32> {
    let mut out = Vec::with_capacity(spans.iter().map(|(a, b)| b - a + GAP).sum());
    for &(a, b) in spans {
        out.extend_from_slice(&audio[a.min(audio.len())..b.min(audio.len())]);
        out.resize(out.len() + GAP, 0.0);
    }
    out
}

/// A time in the joined audio (ms) as a time in the clip (ms), and the index of the stretch it
/// falls in. A time in a gap maps to the end of the stretch before it.
fn locate(spans: &[Span], joined_ms: u64) -> (usize, u64) {
    let t = joined_ms as usize * RATE / 1000;
    let mut at = 0;
    for (i, &(a, b)) in spans.iter().enumerate() {
        let len = b.saturating_sub(a);
        if t < at + len {
            return (i, ((a + t - at) * 1000 / RATE) as u64);
        }
        at += len + GAP;
        if t < at || i + 1 == spans.len() {
            return (i, (b * 1000 / RATE) as u64);
        }
    }
    (0, 0)
}

/// A time in the joined audio (ms) as a time in the clip (ms).
pub fn to_clip_ms(spans: &[Span], joined_ms: u64) -> u64 {
    locate(spans, joined_ms).1
}

/// A start and end in the joined audio as clip times. The end never runs past the stretch the
/// start is in: Whisper's ends often reach a little into the next stretch, which in the clip can
/// be many seconds later.
pub fn to_clip_range(spans: &[Span], start_ms: u64, end_ms: u64) -> (u64, u64) {
    let (i, start) = match locate(spans, start_ms) {
        // A start in the silence after a stretch belongs to the next one (DTW times can come early).
        (i, at) if at == (spans[i].1 * 1000 / RATE) as u64 && i + 1 < spans.len() => {
            (i + 1, (spans[i + 1].0 * 1000 / RATE) as u64)
        }
        found => found,
    };
    let (j, end) = locate(spans, end_ms.max(start_ms));
    let end = match j.cmp(&i) {
        std::cmp::Ordering::Equal => end,
        std::cmp::Ordering::Less => start, // it ended in the silence before
        std::cmp::Ordering::Greater => (spans[i].1 * 1000 / RATE) as u64,
    };
    (start, end.max(start))
}

/// One piece of a Whisper segment: its text bytes (a character can be split over two tokens)
/// and its times in the joined audio.
#[derive(Debug, Clone, PartialEq)]
pub struct Token {
    pub bytes: Vec<u8>,
    pub start_ms: u64,
    pub end_ms: u64,
}

/// A pause this long in the clip starts a new segment, even inside one of Whisper's.
const PAUSE_MS: u64 = 1000;

/// One Whisper segment's tokens as clip-time segments, split where the clip pauses, so a caption
/// never stays up through seconds of silence that the joined audio left out.
pub fn split_segment(spans: &[Span], tokens: &[Token], no_speech: f32) -> Vec<Segment> {
    let mut out: Vec<Segment> = Vec::new();
    let mut bytes = Vec::new();
    let mut piece: Option<(u64, u64)> = None;
    let mut flush = |bytes: &mut Vec<u8>, (start_ms, end_ms): (u64, u64)| {
        let text = String::from_utf8_lossy(&std::mem::take(bytes)).into_owned();
        out.push(Segment { start_ms, end_ms, text, no_speech });
    };
    for t in tokens.iter().filter(|t| !t.bytes.is_empty()) {
        let (start, end) = to_clip_range(spans, t.start_ms, t.end_ms);
        // Whisper can time a sentence's full stop like the next word: closing punctuation stays
        // with the words before it, so a caption never opens with ". Wait what?".
        if piece.is_some() && closing(&t.bytes) {
            bytes.extend_from_slice(&t.bytes);
            continue;
        }
        piece = match piece {
            // A pause inside a word ("$250" ",000" said slowly, "don" "'t") never splits it.
            Some(p) if start > p.1 + PAUSE_MS && !continues(&bytes, &t.bytes) => {
                flush(&mut bytes, p);
                Some((start, end))
            }
            Some((s, e)) => Some((s, e.max(end))),
            None => Some((start, end)),
        };
        bytes.extend_from_slice(&t.bytes);
    }
    if let Some(p) = piece {
        flush(&mut bytes, p);
    }
    out
}

/// Whether `next` continues the word that `prev` ends in: a number's next digits, `'t`, `-known`,
/// a Thai vowel mark or part of a character split over two tokens. Whisper's new words start with
/// a space, and every letter of a script written without spaces is one. Nothing continues a
/// letter of such a script or a sentence's end, so Chinese "我们走吧。" never swallows "3个人".
fn continues(prev: &[u8], next: &[u8]) -> bool {
    let (prev, next) = (String::from_utf8_lossy(prev), String::from_utf8_lossy(next));
    let (Some(last), Some(first)) = (prev.trim_end_matches('\u{FFFD}').chars().last(), next.chars().next()) else {
        return !prev.is_empty() && !next.starts_with(char::is_whitespace);
    };
    !first.is_whitespace()
        && (!unspaced(first) || mark(first))
        && !last.is_whitespace()
        && (!unspaced(last) || prev.ends_with('\u{FFFD}') || mark(first))
        && (!closing(last.to_string().as_bytes()) || matches!(last, ',' | '.') && first.is_ascii_digit())
}

/// A Thai or Lao vowel or tone mark, written on the letter before it.
// shortcut: Thai and Lao only; Khmer, Myanmar and Tibetan marks also count as new words, list
// them if captions in those languages show a mark on its own.
fn mark(c: char) -> bool {
    matches!(c as u32, 0x0E31 | 0x0E34..=0x0E3A | 0x0E47..=0x0E4E | 0x0EB1 | 0x0EB4..=0x0EBC | 0x0EC8..=0x0ECD)
}

/// Adds one Whisper segment's `pieces` (from [`split_segment`]) to `out`. Whisper can end a
/// segment inside a word ("$250," then "000"): a first piece that continues a word joins it,
/// unless it comes so much later that the word must have ended.
// shortcut: a character split between two segments stays two "?" marks (each was decoded on its
// own); join on bytes if real captions ever show one.
pub fn add_pieces(out: &mut Vec<Segment>, pieces: Vec<Segment>) {
    for p in pieces {
        match out.last_mut() {
            Some(last)
                if p.start_ms <= last.end_ms + 3 * PAUSE_MS && continues(last.text.as_bytes(), p.text.as_bytes()) =>
            {
                last.text += &p.text;
                last.end_ms = last.end_ms.max(p.end_ms);
                // Joined pieces are one word: doubt about either is doubt about both.
                last.no_speech = last.no_speech.max(p.no_speech);
            }
            _ => out.push(p),
        }
    }
}

/// Only punctuation that ends a phrase (`.`, `?`, `。`, `…`, a closing quote): it belongs to the
/// words before it. Whisper's tokens that open a phrase start with a space (` "`, ` (`, ` -`), so
/// those join the words after. Part of a character split over two tokens counts as a word.
fn closing(bytes: &[u8]) -> bool {
    let Ok(text) = std::str::from_utf8(bytes) else { return false };
    let text = text.trim_end();
    !text.is_empty()
        && !text.starts_with(char::is_whitespace)
        && text.chars().all(|c| ".,!?;:)]}\"'…。、！？，；：」』）》؟،।".contains(c))
}

/// Lowercase letters and digits only, for comparing phrases.
fn simple(text: &str) -> String {
    text.chars().filter(|c| c.is_alphanumeric() || c.is_whitespace()).collect::<String>().to_lowercase()
}

/// Not words at all: empty, only punctuation, or a sound tag like `[BLANK_AUDIO]` or `(music)`.
fn is_sound(text: &str) -> bool {
    let tagged = |open, close| text.starts_with(open) && text.ends_with(close);
    simple(text).trim().is_empty() || tagged('[', ']') || tagged('(', ')') || tagged('*', '*') || tagged('♪', '♪')
}

/// Not words worth showing, judged on a whole segment or sentence: [`is_sound`], or a phrase
/// Whisper makes up on silence. Never per word: "you" alone is made up, "I got you" isn't.
fn is_noise(text: &str) -> bool {
    let words = simple(text);
    let words = words.split_whitespace().collect::<Vec<_>>().join(" ");
    is_sound(text) || HALLUCINATIONS.contains(&words.as_str())
}

/// `text` in lines of at most `width` characters, broken at spaces; a longer word (or text
/// without spaces, such as Chinese or Japanese) is cut at the width.
pub fn wrap(text: &str, width: usize) -> Vec<String> {
    let mut lines: Vec<String> = Vec::new();
    let mut line = String::new();
    for word in text.split_whitespace() {
        let mut word: Vec<char> = word.chars().collect();
        let used = line.chars().count();
        if used > 0 && used + 1 + word.len() <= width {
            line.push(' ');
            line.extend(&word);
            continue;
        }
        if used > 0 {
            lines.push(std::mem::take(&mut line));
        }
        while word.len() > width {
            let cut = cut_at(&word, width);
            lines.push(word.drain(..cut).collect());
        }
        line = word.into_iter().collect();
    }
    if !line.is_empty() {
        lines.push(line);
    }
    lines
}

/// Whisper's segments as cues: noise and repeats dropped, lines of at most [`LINE`] characters,
/// two lines per cue when they follow each other closely, each cue up at least a second when
/// the next one allows and never overlapping it.
pub fn cues(segments: &[Segment]) -> Vec<Cue> {
    let mut cues: Vec<Cue> = Vec::new();
    let mut last_text = String::new();
    for s in segments {
        let text = s.text.trim();
        if s.no_speech > NO_SPEECH || is_noise(text) || simple(text) == last_text || s.end_ms <= s.start_ms {
            continue;
        }
        last_text = simple(text);
        // A long segment's lines share its time by length.
        let lines = wrap(text, LINE);
        let chars: usize = lines.iter().map(|l| l.chars().count()).sum();
        let span = s.end_ms - s.start_ms;
        let mut at = s.start_ms;
        let mut done = 0;
        for pair in lines.chunks(2) {
            done += pair.iter().map(|l| l.chars().count()).sum::<usize>();
            let end = s.start_ms + span * done as u64 / chars as u64;
            cues.push(Cue { start_ms: at, end_ms: end, lines: pair.to_vec() });
            at = end;
        }
    }
    // Two one-line cues close together become one two-line cue.
    let mut paired: Vec<Cue> = Vec::with_capacity(cues.len());
    for c in cues {
        if let Some(p) = paired.last_mut()
            && p.lines.len() == 1
            && c.lines.len() == 1
            && c.start_ms.saturating_sub(p.end_ms) <= PAIR_GAP_MS
            && c.end_ms.saturating_sub(p.start_ms) <= MAX_MS
        {
            p.lines.extend(c.lines);
            p.end_ms = c.end_ms;
            continue;
        }
        paired.push(c);
    }
    let starts: Vec<u64> = paired.iter().skip(1).map(|c| c.start_ms).chain(Some(u64::MAX)).collect();
    for (c, next) in paired.iter_mut().zip(starts) {
        c.end_ms = c.end_ms.max(c.start_ms + MIN_MS).min(next);
    }
    paired.retain(|c| c.end_ms > c.start_ms);
    paired
}

/// Words shown together in a short's caption: at most this many, and this many characters.
const SHORT_WORDS: usize = 3;
const SHORT_CHARS: usize = 20;
/// A pause this long between words starts a new short caption.
const SHORT_PAUSE_MS: u64 = 350;
/// A short caption stays this long after its last word starts when nothing follows soon.
const SHORT_HOLD_MS: u64 = 600;
/// A short caption comes up this much before its first word's time: word times land about 0.15 s
/// after the word starts (measured with `scripts/caption-timing.ps1`), and early reads better than late.
const SHORT_LEAD_MS: u64 = 120;

/// Whisper's one-word segments as sentences: a new one after closing punctuation or a pause of
/// [`PAUSE_MS`]. Their times run from the first word's start to the last word's end.
pub fn sentences(words: &[Segment]) -> Vec<Segment> {
    sentence_ranges(words)
        .into_iter()
        .map(|r| {
            let part = &words[r];
            let text = part.iter().map(|w| w.text.trim()).filter(|t| !t.is_empty()).collect::<Vec<_>>().join(" ");
            let end_ms = part.iter().map(|w| w.end_ms).max().unwrap_or(0);
            let no_speech = part.iter().map(|w| w.no_speech).fold(0.0, f32::max);
            Segment { start_ms: part[0].start_ms, end_ms, text, no_speech }
        })
        .collect()
}

/// Which `words` make each sentence (see [`sentences`]), so every word is in exactly one.
fn sentence_ranges(words: &[Segment]) -> Vec<std::ops::Range<usize>> {
    let mut out: Vec<std::ops::Range<usize>> = Vec::new();
    let (mut open, mut end_ms) = (false, 0);
    for (i, w) in words.iter().enumerate() {
        let text = w.text.trim();
        match out.last_mut() {
            Some(r) if open && w.start_ms <= end_ms + PAUSE_MS => {
                r.end = i + 1;
                end_ms = end_ms.max(w.end_ms);
            }
            _ => {
                out.push(i..i + 1);
                end_ms = w.end_ms;
            }
        }
        open = !text.ends_with(['.', '?', '!', '。', '？', '！', '؟', '।']);
    }
    out
}

/// Caption pieces (`segments`) as one segment per word, each word's time a share of its piece by
/// length: for captions saved without word times (a clip's `.srt`).
pub fn split_words(segments: &[Segment]) -> Vec<Segment> {
    let mut out = Vec::new();
    for s in segments {
        let words: Vec<&str> = s.text.split_whitespace().collect();
        let total: usize = words.iter().map(|w| w.chars().count() + 1).sum();
        let mut done = 0;
        for w in words {
            let at = |n: usize| s.start_ms + (s.end_ms - s.start_ms) * n as u64 / total.max(1) as u64;
            let len = w.chars().count() + 1;
            out.push(Segment { start_ms: at(done), end_ms: at(done + len), text: w.into(), no_speech: s.no_speech });
            done += len;
        }
    }
    out
}

/// A letter of a script written without spaces (Chinese, Japanese, Thai): its pieces are never
/// joined with a space.
pub fn unspaced(c: char) -> bool {
    // Thai, Lao, Tibetan, Myanmar, Khmer, kana, CJK.
    matches!(
        c as u32,
        0x0E00..=0x0FFF | 0x1000..=0x109F | 0x1780..=0x17FF | 0x3040..=0x30FF | 0x3400..=0x4DBF | 0x4E00..=0x9FFF
    )
}

/// `w` cut into pieces of at most `most` characters, its time shared by length: a "word" in a
/// language written without spaces is a whole phrase. Any other word stays whole (the caption
/// wraps a long one), so "$1,000,000,000,000" never shows in two halves.
fn pieces(w: &Segment, most: usize) -> Vec<Segment> {
    let chars: Vec<char> = w.text.trim().chars().collect();
    if chars.len() <= SHORT_CHARS || !chars.iter().copied().any(unspaced) {
        return vec![w.clone()];
    }
    let span = w.end_ms.saturating_sub(w.start_ms);
    let at = |n: usize| w.start_ms + span * n as u64 / chars.len() as u64;
    let mut out = Vec::new();
    let mut i = 0;
    while i < chars.len() {
        let j = cut_at(&chars, i + most);
        out.push(Segment {
            start_ms: at(i),
            end_ms: at(j),
            text: chars[i..j].iter().collect(),
            no_speech: w.no_speech,
        });
        i = j;
    }
    out
}

/// Where to cut `chars` at `at` or just after, at a letter boundary (Unicode's extended grapheme
/// clusters): never between a letter and its marks (Thai vowels and tone marks, accents, Indic
/// signs), nor inside an emoji joined with U+200D or one with a skin tone. At most `chars.len()`.
fn cut_at(chars: &[char], at: usize) -> usize {
    let at = at.min(chars.len());
    if at == 0 {
        return 0;
    }
    let text: String = chars.iter().collect();
    let mut i = 0;
    for g in text.graphemes(true) {
        if i >= at {
            return i;
        }
        i += g.chars().count();
    }
    chars.len()
}

/// One-word segments as a short's captions: a few words at a time (at most [`SHORT_WORDS`] and
/// [`SHORT_CHARS`]), each up from its first word's start until the next caption or a moment after
/// its last word, so the words on screen are the ones being said. Noise and made-up sentences
/// ("Thanks for watching") are dropped whole.
pub fn word_cues(words: &[Segment]) -> Vec<Cue> {
    timed_word_cues(words).into_iter().map(|(c, _)| c).collect()
}

/// [`word_cues`], each with when its words are said (each word's start, less the same lead), one
/// per word of its text.
pub fn timed_word_cues(words: &[Segment]) -> Vec<(Cue, Vec<u64>)> {
    let heard: Vec<Segment> = words
        .iter()
        .filter(|w| w.no_speech <= NO_SPEECH && !is_sound(w.text.trim()))
        .flat_map(|w| pieces(w, SHORT_CHARS / 2))
        .collect();
    // Sentences Whisper makes up on noise, judged whole (a lone "you" is one, the word isn't).
    let kept: Vec<&Segment> = sentence_ranges(&heard)
        .into_iter()
        .filter(|r| !is_noise(&heard[r.clone()].iter().map(|w| w.text.trim()).collect::<Vec<_>>().join(" ")))
        .flat_map(|r| &heard[r])
        .collect();
    let mut groups: Vec<Vec<&Segment>> = Vec::new();
    for w in kept {
        let text = w.text.trim();
        match groups.last_mut() {
            Some(g)
                if g.len() < SHORT_WORDS
                    && g.iter().map(|w| w.text.trim().chars().count() + 1).sum::<usize>() + text.chars().count()
                        <= SHORT_CHARS
                    && w.start_ms <= g.last().expect("never empty").end_ms + SHORT_PAUSE_MS
                    && !g
                        .last()
                        .expect("never empty")
                        .text
                        .trim()
                        .ends_with([',', '.', '?', '!', ';', ':', '،', '؟', '।'])
                    && !text.chars().chain(g[0].text.chars()).any(unspaced) =>
            {
                g.push(w)
            }
            _ => groups.push(vec![w]),
        }
    }
    let mut cues: Vec<(Cue, Vec<u64>)> = groups
        .iter()
        .map(|g| {
            let last = g.last().expect("never empty");
            let text = g.iter().map(|w| w.text.trim()).collect::<Vec<_>>().join(" ");
            let cue = Cue {
                start_ms: g[0].start_ms.saturating_sub(SHORT_LEAD_MS),
                end_ms: last.end_ms.max(last.start_ms + SHORT_HOLD_MS),
                lines: vec![text],
            };
            (cue, g.iter().map(|w| w.start_ms.saturating_sub(SHORT_LEAD_MS)).collect())
        })
        .collect();
    let starts: Vec<u64> = cues.iter().skip(1).map(|c| c.0.start_ms).chain(Some(u64::MAX)).collect();
    for ((c, _), next) in cues.iter_mut().zip(starts) {
        // Up until the next caption when it follows soon, so the text doesn't blink between.
        c.end_ms = if next.saturating_sub(c.end_ms) <= SHORT_HOLD_MS { next } else { c.end_ms.min(next) };
    }
    cues.retain(|c| c.0.end_ms > c.0.start_ms);
    cues
}

/// Stretches of speech (`heard_ms`, sorted) at least `least_ms` long with no word in them
/// (`words` sorted by start): from a stretch's start to its first word, from one word's end to the
/// next word's start, and from its last word's end to the stretch's end.
pub fn holes(heard_ms: &[(u64, u64)], words: &[Segment], least_ms: u64) -> Vec<(u64, u64)> {
    let mut out = Vec::new();
    for &(a, b) in heard_ms {
        let mut from = a;
        for w in words.iter().filter(|w| a <= w.start_ms && w.start_ms <= b) {
            if w.start_ms.saturating_sub(from) >= least_ms {
                out.push((from, w.start_ms));
            }
            from = from.max(w.end_ms);
        }
        if b.saturating_sub(from) >= least_ms {
            out.push((from, b));
        }
    }
    out
}

/// A word heard again this close to the same word already kept is that word twice.
const SAME_WORD_MS: u64 = 400;

/// Adds the words heard again (`more`) that start inside one of `holes` to `words`, keeping them
/// sorted. A hole's edge is listened to with a little to spare, so the word next to it can come back
/// with a slightly different time: one matching a kept word within [`SAME_WORD_MS`] is dropped.
pub fn fill_holes(words: &mut Vec<Segment>, more: Vec<Segment>, holes: &[(u64, u64)]) {
    for w in more {
        let inside = holes.iter().any(|&(a, b)| a <= w.start_ms && w.start_ms < b);
        let twice =
            words.iter().any(|k| k.start_ms.abs_diff(w.start_ms) <= SAME_WORD_MS && simple(&k.text) == simple(&w.text));
        if inside && !twice {
            words.push(w);
        }
    }
    words.sort_by_key(|w| w.start_ms);
}

fn timestamp(ms: u64) -> String {
    format!("{:02}:{:02}:{:02},{:03}", ms / 3_600_000, ms / 60_000 % 60, ms / 1000 % 60, ms % 1000)
}

/// SubRip text: UTF-8 with a byte order mark and Windows line ends, which every player reads
/// (the mark keeps non-English text right in older Windows players).
pub fn srt(cues: &[Cue]) -> String {
    let mut out = String::from("\u{feff}");
    for (i, c) in cues.iter().enumerate() {
        out += &format!("{}\r\n{} --> {}\r\n", i + 1, timestamp(c.start_ms), timestamp(c.end_ms));
        for line in &c.lines {
            // "-->" in a caption reads back as a timing line, and the caption is lost.
            let mut line = line.clone();
            while line.contains("-->") {
                line = line.replace("-->", "->"); // "--->" leaves one more
            }
            out += &line;
            out += "\r\n";
        }
        out += "\r\n";
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn holes_are_speech_without_words() {
        let heard = [(0, 10_000), (12_000, 13_000), (20_000, 25_000)];
        // Words at 1 s, 1.5 s (to 1.8 s), 6 s (to 6.4 s) in the first stretch; none in the short one; one at 24 s.
        let words = [seg(1_000, 1_300, "a"), seg(1_500, 1_800, "b"), seg(6_000, 6_400, "c"), seg(24_000, 24_300, "d")];
        let got = holes(&heard, &words, 2_000);
        assert_eq!(got, vec![(1_800, 6_000), (6_400, 10_000), (20_000, 24_000)]);
        assert_eq!(holes(&heard, &[], 2_000), vec![(0, 10_000), (20_000, 25_000)]);
    }

    #[test]
    fn a_word_heard_again_at_a_holes_edge_is_kept_once() {
        let mut words = vec![seg(10_000, 10_300, " so"), seg(13_000, 13_300, " okay")];
        let more = vec![
            seg(9_990, 10_310, " So"),     // the word before the hole, again
            seg(11_000, 11_300, " wait"),  // new, inside the hole
            seg(12_980, 13_200, " okay,"), // the word after the hole, again
            seg(14_000, 14_200, " far"),   // outside every hole
            seg(10_350, 10_600, " then"),  // new, just after a kept word
            seg(13_000, 13_200, " late"),  // at the hole's end: outside
        ];
        fill_holes(&mut words, more, &[(10_300, 13_000)]);
        let texts: Vec<&str> = words.iter().map(|w| w.text.as_str()).collect();
        assert_eq!(texts, [" so", " then", " wait", " okay"]);
    }

    fn seg(start_ms: u64, end_ms: u64, text: &str) -> Segment {
        Segment { start_ms, end_ms, text: text.into(), no_speech: 0.0 }
    }

    /// One-word segments, each 250 ms long, at the given starts.
    fn said(words: &[(u64, &str)]) -> Vec<Segment> {
        words.iter().map(|&(t, w)| seg(t, t + 250, w)).collect()
    }

    #[test]
    fn a_short_shows_a_few_words_at_a_time_as_they_are_said() {
        let w = said(&[
            (1_000, "Okay"),
            (1_300, "so"),
            (1_600, "we"),
            (1_900, "have"),
            (2_200, "people."),
            (5_000, "Wait,"),
            (5_300, "what?"),
        ]);
        let c = word_cues(&w);
        let text: Vec<String> = c.iter().map(|c| c.lines.join(" ")).collect();
        assert_eq!(text, ["Okay so we", "have people.", "Wait,", "what?"], "3 words at most, broken after punctuation");
        assert_eq!(c[0].start_ms, 880, "a moment before the first word");
        assert_eq!(c[0].end_ms, c[1].start_ms, "up until the next when it follows soon");
        assert_eq!(c[1].end_ms, 2_800, "held a moment past the last word when nothing follows");
        assert!(c.iter().all(|c| c.lines.len() == 1 && c.lines[0].chars().count() <= SHORT_CHARS));
        // 8 + 1 + 8 + 1 + 3 = 21 characters with the spaces: one too many for a caption.
        let w = said(&[(1_000, "abcdefgh"), (1_300, "abcdefgh"), (1_600, "abc")]);
        let text: Vec<String> = word_cues(&w).iter().map(|c| c.lines.join(" ")).collect();
        assert_eq!(text, ["abcdefgh abcdefgh", "abc"], "the spaces count");
        // Two captions at the same moment: the first is up for no time, so it never shows.
        let c = word_cues(&[seg(1_000, 1_250, "Go."), seg(1_000, 1_250, "now")]);
        assert_eq!(c.iter().map(|c| c.lines.join(" ")).collect::<Vec<_>>(), ["now"]);
    }

    #[test]
    fn a_pause_or_noise_ends_a_short_caption() {
        let w = said(&[
            (1_000, "one"),
            (1_900, "two"),
            (2_200, "[Music]"),
            (6_000, "Thanks"),
            (6_300, "for"),
            (6_600, "watching."),
        ]);
        let text: Vec<String> = word_cues(&w).iter().map(|c| c.lines.join(" ")).collect();
        assert_eq!(text, ["one", "two"], "a pause splits, sound tags and made-up sign-offs go");
        let mut unsure = said(&[(1_000, "maybe")]);
        unsure[0].no_speech = 0.9;
        assert!(word_cues(&unsure).is_empty());
        assert_eq!(word_cues(&said(&[(1_000, "you"), (1_300, "won!")])).len(), 1, "\"you\" in a sentence stays");
    }

    fn word_texts(w: &[Segment]) -> Vec<String> {
        word_cues(w).iter().map(|c| c.lines.join(" ")).collect()
    }

    #[test]
    fn you_is_only_made_up_when_it_is_the_whole_sentence() {
        let at = |words: &[&str]| -> Vec<Segment> {
            said(&words.iter().enumerate().map(|(i, w)| (1_000 + 300 * i as u64, *w)).collect::<Vec<_>>())
        };
        assert_eq!(word_texts(&at(&[" I", " got", " you"])), ["I got you"]);
        assert_eq!(word_texts(&at(&[" I", " got", " you", " yeah"])), ["I got you", "yeah"]);
        assert_eq!(word_texts(&at(&[" I", " got", " your", " back"])), ["I got your", "back"]);
        assert_eq!(word_texts(&at(&[" you", " won!"])), ["you won!"]);
        assert_eq!(word_texts(&at(&[" Thank", " you."])), ["Thank you."]);
        assert!(word_texts(&at(&[" you"])).is_empty(), "a lone \"you\" is made up");
        assert!(word_texts(&at(&[" You."])).is_empty());
        assert!(word_texts(&at(&[" Thanks", " for", " watching!"])).is_empty());
        // Whole segments for a clip's .srt.
        let lines = |s: &[Segment]| cues(s).into_iter().map(|c| c.lines.join(" ")).collect::<Vec<_>>();
        assert!(lines(&[seg(0, 1000, " you")]).is_empty());
        assert_eq!(lines(&[seg(0, 1000, " Thank you.")]), ["Thank you."]);
        assert_eq!(lines(&[seg(0, 1000, " I got you, I got you")]), ["I got you, I got you"]);
    }

    #[test]
    fn a_word_whisper_splits_into_tokens_stays_one_word() {
        let spans = [(0, 30 * RATE)];
        let tok = |text: &str, start_ms, end_ms| Token { bytes: text.as_bytes().to_vec(), start_ms, end_ms };
        let words = |toks: &[Token]| split_segment(&spans, toks, 0.0);
        let texts = |s: &[Segment]| s.iter().map(|s| s.text.clone()).collect::<Vec<_>>();
        // "$250,000" said slowly: 1.5 s between "250" and ",000".
        let slow = [tok(" $", 100, 300), tok("250", 300, 600), tok(",", 2_100, 2_150), tok("000", 2_150, 2_500)];
        let w = words(&[vec![tok(" won", 0, 100)], slow.to_vec()].concat());
        assert_eq!(texts(&w), [" won $250,000"], "one caption-line piece");
        let w = words(&slow);
        assert_eq!(texts(&w), [" $250,000"]);
        assert_eq!((w[0].start_ms, w[0].end_ms), (100, 2_500));
        assert_eq!(word_texts(&w), ["$250,000"]);
        assert_eq!(cues(&w).iter().map(|c| c.lines.join(" ")).collect::<Vec<_>>(), ["$250,000"], ".srt");
        let cases: [&[Token]; 3] = [
            &[tok(" $", 0, 100), tok("25", 100, 300), tok(",", 1_500, 1_550), tok("000", 1_550, 1_800)],
            &[tok(" 1", 0, 200), tok(".", 1_400, 1_450), tok("5", 1_450, 1_700)],
            &[tok(" don", 0, 200), tok("'t", 1_500, 1_700)],
        ];
        let got: Vec<Vec<String>> = cases.iter().map(|t| word_texts(&words(t))).collect();
        assert_eq!(got, [["$25,000"], ["1.5"], ["don't"]]);
        // A new word after the pause still splits.
        assert_eq!(texts(&words(&[tok(" 250", 0, 300), tok(" thousand", 1_500, 1_800)])), [" 250", " thousand"]);
        // Whisper can end a segment inside the word: its pieces join.
        let mut out = Vec::new();
        add_pieces(
            &mut out,
            words(&[tok(" I", 0, 50), tok(" won", 50, 100), tok(" $", 100, 300), tok("250,", 300, 600)]),
        );
        add_pieces(&mut out, words(&[tok("000", 2_100, 2_500)]));
        add_pieces(&mut out, words(&[tok(" today", 2_600, 2_900)]));
        add_pieces(&mut out, words(&[tok(" 好", 4_000, 4_100)]));
        add_pieces(&mut out, words(&[tok("走", 6_000, 6_100)]));
        assert_eq!(texts(&out), [" I won $250,000", " today", " 好", "走"], "letters without spaces are words");
        assert_eq!(out[0].end_ms, 2_500);
        // Chinese segments start without a space: a digit after a sentence or a letter is new.
        let mut zh = Vec::new();
        add_pieces(&mut zh, words(&[tok("我们走吧。", 1_000, 2_000)]));
        add_pieces(&mut zh, words(&[tok("3个人来了", 2_500, 3_500)]));
        add_pieces(&mut zh, words(&[tok("2个", 4_000, 4_500)]));
        assert_eq!(texts(&zh), ["我们走吧。", "3个人来了", "2个"]);
        // A Thai vowel mark stays on its letter; a continuation long after isn't one word.
        let mut th = Vec::new();
        add_pieces(&mut th, words(&[tok(" ส", 0, 100)]));
        add_pieces(&mut th, words(&[tok("\u{0E31}", 300, 400)]));
        add_pieces(&mut th, words(&[tok(" won $1,", 500, 600)]));
        add_pieces(&mut th, words(&[tok("000", 9_000, 9_100)]));
        assert_eq!(texts(&th), [" ส\u{0E31}", " won $1,", "000"]);
        // Joined pieces keep the bigger doubt.
        let mut doubt = vec![seg(0, 100, " don")];
        add_pieces(&mut doubt, vec![Segment { no_speech: 0.9, ..seg(150, 200, "'t") }]);
        assert_eq!((doubt[0].text.as_str(), doubt[0].no_speech), (" don't", 0.9));
        // The .srt read back for a short: words split at spaces only.
        let back = split_words(&[seg(0, 1_000, "I won $250,000 today")]);
        assert_eq!(back.iter().map(|s| s.text.as_str()).collect::<Vec<_>>(), ["I", "won", "$250,000", "today"]);
        // A long word in a spaced language is never cut.
        assert_eq!(word_texts(&[seg(0, 900, " $1,000,000,000,000,000")]), ["$1,000,000,000,000,000"]);
        // Only broken bytes so far (half of "我"): the rest joins, a space or nothing before doesn't.
        assert!(continues(&[0xE6, 0x88], &[0x91]));
        assert!(!continues(&[0xE6, 0x88], b" x"));
        assert!(!continues(b"", b"x"));
    }

    #[test]
    fn overlapping_word_times_never_show_a_word_twice() {
        // Late word ends: "won." ends after "Next" starts.
        let w = vec![
            seg(1_000, 1_350, "We"),
            seg(1_300, 1_650, "won."),
            seg(1_600, 1_950, "Next"),
            seg(1_900, 2_250, "round"),
        ];
        let text: Vec<String> = word_cues(&w).iter().map(|c| c.lines.join(" ")).collect();
        assert_eq!(text, ["We won.", "Next round"]);
    }

    #[test]
    fn a_long_unspaced_phrase_is_shown_in_pieces() {
        let c = word_cues(&[seg(1_000, 3_400, "信じられないことが起きたんだよ本当に信じられない")]);
        assert!(c.len() >= 2 && c.iter().all(|c| c.lines[0].chars().count() <= SHORT_CHARS / 2), "{c:?}");
        assert!(c.windows(2).all(|p| p[0].start_ms < p[1].start_ms), "shown in turn as it is said");
    }

    #[test]
    fn a_start_in_the_silence_between_stretches_belongs_to_the_next() {
        // Stretches at 1-2 s and 10-11 s, joined: 0-1000 ms, a 100 ms gap, then 1100-2100 ms.
        let spans = [(RATE, 2 * RATE), (10 * RATE, 11 * RATE)];
        assert_eq!(to_clip_range(&spans, 1_050, 1_400), (10_000, 10_300), "starts with the next stretch");
        assert_eq!(to_clip_range(&spans, 1_020, 1_060), (10_000, 10_000), "all in the silence: nothing long");
        assert_eq!(to_clip_range(&spans, 500, 700), (1_500, 1_700));
    }

    #[test]
    fn words_join_into_sentences_and_pieces_split_into_words() {
        let w = said(&[(1_000, "We"), (1_300, "won."), (1_600, "Next"), (1_900, "round"), (4_000, "go")]);
        let s = sentences(&w);
        let got: Vec<(u64, u64, &str)> = s.iter().map(|s| (s.start_ms, s.end_ms, s.text.as_str())).collect();
        assert_eq!(got, [(1_000, 1_550, "We won."), (1_600, 2_150, "Next round"), (4_000, 4_250, "go")]);
        let split = split_words(&[seg(0, 1_000, "ab cdefg")]);
        let got: Vec<(u64, u64, &str)> = split.iter().map(|s| (s.start_ms, s.end_ms, s.text.as_str())).collect();
        assert_eq!(got, [(0, 333, "ab"), (333, 1_000, "cdefg")], "times shared by length");
        let later = split_words(&[seg(1_000, 2_000, "ab cdefg")]);
        assert_eq!(later.iter().map(|s| (s.start_ms, s.end_ms)).collect::<Vec<_>>(), [(1_000, 1_333), (1_333, 2_000)]);
    }

    #[test]
    fn joined_speech_maps_back_to_clip_times() {
        let audio: Vec<f32> = (0..10 * RATE).map(|i| i as f32).collect();
        let spans = [(RATE, 2 * RATE), (5 * RATE, 7 * RATE)];
        let joined = join_speech(&audio, &spans);
        assert_eq!(joined.len(), 3 * RATE + 2 * GAP);
        assert_eq!(joined[0], RATE as f32);
        assert_eq!(joined[RATE + GAP], (5 * RATE) as f32, "second stretch after the gap");
        assert_eq!(to_clip_ms(&spans, 0), 1000);
        assert_eq!(to_clip_ms(&spans, 500), 1500);
        assert_eq!(to_clip_ms(&spans, 1050), 2000, "in the gap: end of the first stretch");
        assert_eq!(to_clip_ms(&spans, 1100), 5000);
        assert_eq!(to_clip_ms(&spans, 2600), 6500);
        assert_eq!(to_clip_ms(&spans, 9000), 7000, "past the end: end of the last stretch");
        assert_eq!(to_clip_ms(&[], 500), 0);
        assert_eq!(to_clip_range(&spans, 800, 1050), (1800, 2000), "inside one stretch");
        assert_eq!(to_clip_range(&spans, 800, 1300), (1800, 2000), "an end in the next stretch stays in this one");
        assert_eq!(to_clip_range(&spans, 1200, 1100), (5100, 5100), "never ends before it starts");
        assert_eq!(to_clip_range(&spans, 9000, 9500), (7000, 7000), "after the last stretch: its end");
        assert_eq!(join_speech(&audio[..RATE], &[(RATE / 2, 3 * RATE)]).len(), RATE / 2 + GAP, "clamped");
    }

    #[test]
    fn segments_split_where_the_clip_pauses() {
        let spans = [(0, 2 * RATE), (10 * RATE, 12 * RATE)];
        let tok = |text: &str, start_ms, end_ms| Token { bytes: text.as_bytes().to_vec(), start_ms, end_ms };
        // "Nice shot," in the first stretch; the end of "shot," runs into the second one.
        let tokens = [
            tok(" Nice", 100, 600),
            tok(" shot,", 700, 2200),
            tok("", 2200, 2200),
            tok(" rotate", 2200, 2900),
            tok(" now", 3000, 3500),
        ];
        let s = split_segment(&spans, &tokens, 0.1);
        assert_eq!(s.len(), 2, "{s:?}");
        assert_eq!((s[0].text.as_str(), s[0].start_ms, s[0].end_ms), (" Nice shot,", 100, 2000));
        assert_eq!((s[1].text.as_str(), s[1].start_ms, s[1].end_ms), (" rotate now", 10_100, 11_400));
        assert_eq!(s[1].no_speech, 0.1);
        // A character split over two tokens comes back whole.
        let e = "é".as_bytes();
        let s = split_segment(
            &spans,
            &[
                tok(" caf", 0, 100),
                Token { bytes: e[..1].to_vec(), start_ms: 100, end_ms: 150 },
                Token { bytes: e[1..].to_vec(), start_ms: 150, end_ms: 200 },
            ],
            0.0,
        );
        assert_eq!(s[0].text, " café");
        assert!(split_segment(&spans, &[], 0.0).is_empty());
        // A pause of exactly a second doesn't split.
        assert_eq!(split_segment(&spans, &[tok(" a", 0, 500), tok(" b", 1500, 1900)], 0.0).len(), 1);
        // A full stop timed like the next word, after a pause, stays with its sentence.
        let s = split_segment(&spans, &[tok(" items", 100, 600), tok(".", 2100, 2150), tok(" Wait", 2200, 2600)], 0.0);
        assert_eq!(s.iter().map(|s| s.text.as_str()).collect::<Vec<_>>(), [" items.", " Wait"]);
        assert_eq!(s[0].end_ms, 600, "the stop doesn't stretch the caption over the pause");
        let words = |toks: &[Token]| split_segment(&spans, toks, 0.0).into_iter().map(|s| s.text).collect::<Vec<_>>();
        assert_eq!(words(&[tok(" 好", 100, 600), tok("。", 2100, 2150), tok(" 走", 2200, 2600)]), [" 好。", " 走"]);
        assert_eq!(
            words(&[tok(" items.", 100, 600), tok(" \"", 2100, 2150), tok("Wait\"", 2200, 2600)]),
            [" items.", " \"Wait\""],
            "an opening quote goes with the words after it"
        );
    }

    #[test]
    fn cuts_never_split_a_letter_from_its_marks() {
        // Thai is written without spaces, with vowel and tone marks above and below letters.
        // Each part starts where a letter (with its marks) starts.
        let whole = |parts: &[&str]| {
            let text = parts.concat();
            let starts: Vec<usize> = text.grapheme_indices(true).map(|(i, _)| i).collect();
            parts.iter().scan(0, |at, p| Some(std::mem::replace(at, *at + p.len()))).all(|i| starts.contains(&i))
        };
        // "ำ" (SARA AM) is a spacing mark: น้ำ, ทำ, คำ, จำ.
        let thai = "สวัสดีครับผมชื่อสมชายน้ำทำคำจำ";
        for width in 1..8 {
            let lines = wrap(thai, width);
            assert_eq!(lines.concat(), thai);
            assert!(whole(&lines.iter().map(String::as_str).collect::<Vec<_>>()), "{width}: {lines:?}");
        }
        assert_eq!(wrap("น้ำ", 1), ["น้ำ"]);
        // A Devanagari conjunct (क्ष) stays whole.
        assert!((1..4).all(|w| whole(&wrap("क्षमा", w).iter().map(String::as_str).collect::<Vec<_>>())));
        assert_eq!(wrap("สวัสดี", 2), ["สวั", "สดี"]);
        // A family emoji is four people joined by U+200D; a skin tone follows its hand.
        let family = "👨\u{200D}👩\u{200D}👧\u{200D}👦";
        assert_eq!(wrap(&format!("ab{family}cd"), 3), [format!("ab{family}"), "cd".into()]);
        assert_eq!(wrap("👍\u{1F3FD}👍\u{1F3FD}", 1), ["👍\u{1F3FD}", "👍\u{1F3FD}"]);
        assert_eq!(cut_at(&['a', '\u{301}'], 5), 2, "never past the end");
        let long = seg(0, 2100, &thai.repeat(2));
        let p = pieces(&long, 5);
        assert_eq!(p.iter().map(|s| s.text.as_str()).collect::<String>(), thai.repeat(2));
        assert!(whole(&p.iter().map(|s| s.text.as_str()).collect::<Vec<_>>()), "{p:?}");
        assert!(p.windows(2).all(|w| w[0].end_ms == w[1].start_ms));
        let p = pieces(&seg(1_000, 3_100, &thai.repeat(2)), 5);
        assert_eq!((p[0].start_ms, p[p.len() - 1].end_ms), (1_000, 3_100), "the phrase's own times");
    }

    #[test]
    fn arabic_and_hindi_punctuation_ends_phrases() {
        assert!(closing("؟".as_bytes()) && closing("،".as_bytes()) && closing("।".as_bytes()));
        assert!(!closing(b"Wait") && !closing(b" ") && !closing(b" ."), "words, spaces and openers aren't");
        let w = |t: &str, s| seg(s, s + 100, t);
        let r = sentence_ranges(&[w("كيف؟", 0), w("جيد", 200), w("ठीक।", 400), w("हाँ", 600)]);
        assert_eq!(r, [0..1, 1..3, 3..4]);
    }

    #[test]
    fn wrap_breaks_at_spaces_and_cuts_long_words() {
        assert_eq!(wrap("one two three", 7), ["one two", "three"]);
        assert_eq!(wrap("  spaced   out  ", 42), ["spaced out"]);
        assert_eq!(wrap("abcdefghij", 4), ["abcd", "efgh", "ij"]);
        assert_eq!(wrap("ab cd", 4), ["ab", "cd"], "the space counts");
        assert_eq!(wrap("日本語のテキスト", 3), ["日本語", "のテキ", "スト"], "counts characters, not bytes");
        assert!(wrap("", 42).is_empty());
        let long = "Okay, we are pushing the left side now. Watch the corner, there is one player behind the boxes.";
        assert!(wrap(long, LINE).iter().all(|l| l.chars().count() <= LINE));
    }

    #[test]
    fn noise_repeats_and_unlikely_speech_are_dropped() {
        let mut quiet = seg(9000, 9500, "Really?");
        quiet.no_speech = 0.9;
        let c = cues(&[
            seg(0, 1000, " [BLANK_AUDIO]"),
            seg(1000, 2000, "(music)"),
            seg(2000, 3000, " Thanks for watching!"),
            seg(3000, 4000, " ..."),
            seg(4000, 5000, " Push left."),
            seg(5000, 6000, " push left"),
            quiet,
            seg(7000, 7000, "zero length"),
        ]);
        assert_eq!(c, [Cue { start_ms: 4000, end_ms: 5000, lines: vec!["Push left.".into()] }]);
        assert!(is_noise("*laughs*") && is_noise("♪ la la ♪"));
        assert!(!is_noise("(laughs) Nice one") && !is_noise("Nice one [sic]"), "only a whole tag is noise");
        let mut edge = seg(0, 1000, "Maybe.");
        edge.no_speech = NO_SPEECH;
        assert_eq!(cues(&[edge]).len(), 1, "Whisper's own threshold is still speech");
    }

    #[test]
    fn a_cue_cut_to_nothing_by_the_next_is_dropped() {
        let two_lines = "Behind you, behind you, turn around now, quickly!";
        let c = cues(&[seg(0, 2000, two_lines), seg(0, 1000, "Go.")]);
        assert_eq!(c, [Cue { start_ms: 0, end_ms: 1000, lines: vec!["Go.".into()] }]);
    }

    #[test]
    fn close_lines_pair_up_and_long_segments_split() {
        let c = cues(&[seg(0, 1200, "Nice shot."), seg(1300, 2000, "He is low."), seg(4000, 5000, "Rotate.")]);
        assert_eq!(c.len(), 2);
        assert_eq!(c[0].lines, ["Nice shot.", "He is low."]);
        assert_eq!((c[0].start_ms, c[0].end_ms), (0, 2000));
        assert_eq!(c[1].lines, ["Rotate."]);

        let long = "word ".repeat(40); // 199 characters: five lines, three cues
        let c = cues(&[seg(10_000, 20_000, &long)]);
        assert_eq!(c.iter().map(|c| c.lines.len()).collect::<Vec<_>>(), [2, 2, 1]);
        assert_eq!(c[0].start_ms, 10_000);
        assert_eq!(c[2].end_ms, 20_000);
        assert!(c.windows(2).all(|w| w[0].end_ms == w[1].start_ms), "{c:?}");
    }

    #[test]
    fn short_cues_stay_up_a_second_without_overlapping() {
        let c = cues(&[
            seg(0, 200, "Go."),
            seg(3000, 3100, "Now."),
            seg(3600, 5000, "Behind you, behind you, turn around now!"),
        ]);
        assert_eq!((c[0].start_ms, c[0].end_ms), (0, 1000));
        assert_eq!(c[1].lines, ["Now.", "Behind you, behind you, turn around now!"]);
        assert_eq!((c[1].start_ms, c[1].end_ms), (3000, 5000));
        let c = cues(&[seg(0, 200, "Go."), seg(900, 1000, "Stop."), seg(1000, 7500, "x")]);
        assert_eq!(c.len(), 3, "too far apart, then too long together: no pairs");
        assert_eq!((c[0].end_ms, c[1].end_ms), (900, 1000), "cut at the next cue");
    }

    #[test]
    fn srt_is_numbered_with_comma_milliseconds() {
        let text = srt(&[
            Cue { start_ms: 1500, end_ms: 3_725_042, lines: vec!["Hi.".into(), "Två".into()] },
            Cue { start_ms: 4_000_000, end_ms: 4_000_001, lines: vec!["Bye.".into()] },
        ]);
        assert_eq!(
            text,
            "\u{feff}1\r\n00:00:01,500 --> 01:02:05,042\r\nHi.\r\nTvå\r\n\r\n2\r\n01:06:40,000 --> 01:06:40,001\r\nBye.\r\n\r\n"
        );
        assert_eq!(srt(&[]), "\u{feff}");
        // Found by fuzzing: the arrow would make the caption a timing line.
        let arrow = srt(&[Cue { start_ms: 0, end_ms: 1000, lines: vec!["-->A".into()] }]);
        assert!(arrow.ends_with("\r\n->A\r\n\r\n"), "{arrow:?}");
        let arrows = srt(&[Cue { start_ms: 0, end_ms: 1000, lines: vec![":M--->>".into()] }]);
        assert!(!arrows.split("\r\n").skip(2).any(|l| l.contains("-->")), "{arrows:?}");
    }
}
