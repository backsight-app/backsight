#![no_main]
//! The optional helper's answers: any text a service sends back is checked before it's used.
use backsight_ai::{Ask, answer};
use libfuzzer_sys::fuzz_target;

fuzz_target!(|text: &str| {
    let ask = Ask { duration_ms: 3_600_000, most: 10, ..Ask::default() };
    let _ = answer::without_thinking(text);
    let _ = answer::clean(text, 100);
    if let Ok(picks) = answer::parse(text, &ask) {
        for p in &picks {
            assert!(p.start_ms < p.end_ms && p.end_ms <= ask.duration_ms && p.score <= 100, "{p:?}");
            assert!(!p.title.is_empty() && p.title.chars().count() <= 100, "{p:?}");
            assert!(!p.title.chars().any(char::is_control), "{p:?}");
        }
        assert!(answer::tidy(picks, ask.most).len() <= ask.most);
    }
});
