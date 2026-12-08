#![no_main]
//! The knowledge bank's readers of text and files Backsight doesn't control: words heard (voice
//! lines, names, the caption model's prompt) and a game's overlay map read back from disk.
use backsight_knowledge::{hud::Map, words};
use libfuzzer_sys::fuzz_target;

fuzz_target!(|data: &[u8]| {
    if let Some(map) = Map::from_bytes(data) {
        assert_eq!(map.counts.len(), (map.cols * map.rows) as usize);
        assert_eq!(Map::from_bytes(&map.to_bytes()), Some(map.clone()), "reads back");
        let still = map.mask();
        let merged = Map::merge(Some(map.clone()), map.cols, map.rows, &still).unwrap();
        assert!(merged.shorts >= 1 && merged.shorts <= 255);
    }
    let Ok(text) = std::str::from_utf8(data) else { return };
    let sentences: Vec<&str> = text.split('\n').collect();
    if let Some(p) = words::phrase(text) {
        let n = p.split(' ').count();
        assert!((words::LINE_WORDS.0..=words::LINE_WORDS.1).contains(&n), "{p:?}");
        assert_eq!(words::normalise(&p), p, "already plain");
    }
    let names = words::names(sentences.iter().copied());
    let base = "A Backsight clip.";
    let prompt = words::prompt(base, &names);
    assert!(prompt.starts_with(base) && (prompt.len() <= words::PROMPT_CHARS || names.is_empty()), "{prompt:?}");
    let lines: Vec<String> = sentences.iter().filter_map(|s| words::phrase(s)).collect();
    let (drop, heard) = words::voice_lines_in(&sentences, &lines);
    assert_eq!(drop.len(), sentences.len());
    assert!(heard >= drop.iter().filter(|d| **d).count().min(1));
});
