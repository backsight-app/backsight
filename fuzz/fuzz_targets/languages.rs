#![no_main]
//! The spoken-language setting (a hand-edited settings file can hold anything) as Whisper is told
//! it, and a video's name read for the game Whisper is told about.
use backsight_captions::{game_of, language_code};
use libfuzzer_sys::fuzz_target;

fuzz_target!(|text: &str| {
    let code = language_code(text);
    assert!(code == "auto" || code == text.trim(), "{text:?} -> {code:?}");
    assert_eq!(language_code(code), code, "the same code again");
    let _ = game_of(std::path::Path::new(text));
});
