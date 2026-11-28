#![no_main]
//! Caption text Backsight doesn't control: a .srt the user edited (read back for shorts), and the
//! words Whisper hears (any text, any times), turned into caption lines, word captions, sentences
//! and the holes listened to again.
use backsight_captions::cues::{self, Segment};
use backsight_encode::burn;
use libfuzzer_sys::fuzz_target;

fuzz_target!(|text: &str| {
    for c in burn::parse_srt(text) {
        assert!(c.start_us <= c.end_us, "{c:?}");
        for (_, r) in &c.words {
            assert!(c.text.get(r.clone()).is_some(), "word range off a character boundary: {c:?}");
        }
    }
    let _ = burn::title_cue(text);
    for line in cues::wrap(text, cues::LINE) {
        assert!(line.chars().count() <= cues::LINE || !line.contains(' '), "{line:?}");
    }

    // Words with made-up times that only move forward, some touching, some with gaps.
    let mut t = 0;
    let words: Vec<Segment> = text
        .split(' ')
        .enumerate()
        .map(|(i, w)| {
            let start = t + (i as u64 * 7) % 400;
            t = start + (w.len() as u64 * 37) % 900;
            Segment { start_ms: start, end_ms: t, text: w.to_owned(), no_speech: (i % 3) as f32 * 0.4 }
        })
        .collect();
    for c in cues::cues(&words).iter().chain(&cues::word_cues(&words)) {
        assert!(c.start_ms <= c.end_ms, "{c:?}");
    }
    for (c, starts) in cues::timed_word_cues(&words) {
        assert!(starts.windows(2).all(|w| w[0] <= w[1]), "{c:?} {starts:?}");
    }
    let said = cues::sentences(&words);
    for s in cues::split_words(&said) {
        assert!(s.start_ms <= s.end_ms, "{s:?}");
    }
    let made = cues::cues(&words);
    let back = burn::parse_srt(&cues::srt(&made));
    assert_eq!(back.len(), made.len(), "a written .srt reads back whole: {text:?} {made:?}");

    let heard: Vec<(u64, u64)> = words.iter().map(|w| (w.start_ms, w.end_ms + 2500)).collect();
    let holes = cues::holes(&heard, &words, 2000);
    assert!(holes.iter().all(|h| h.0 < h.1), "{holes:?}");
    let mut all = words.clone();
    cues::fill_holes(&mut all, words, &holes);
});
