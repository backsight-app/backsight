#![no_main]
//! Ollama's model lists, shapes (/api/show) and loaded models (/api/ps): read before the fit math.
use backsight_ai::{fit, ollama};
use libfuzzer_sys::fuzz_target;

fuzz_target!(|data: &[u8]| {
    let Some((&size, rest)) = data.split_first() else { return };
    let Ok(text) = std::str::from_utf8(rest) else { return };
    let size = u64::from(size) << 30;
    if let Some(s) = fit::parse(text, size) {
        assert!(s.layers > 0 && s.heads > 0 && s.key_length > 0 && s.value_length > 0, "{s:?}");
        let card = fit::Card { total: 8 << 30, in_use: 1 << 30 };
        let small = fit::memory(&s, 8_192, fit::F16);
        assert!(small >= s.size && fit::memory(&s, 32_768, fit::F16) >= small);
        assert!(fit::usual_ctx(&s) <= fit::USUAL_CTX);
        let _ = fit::rating(small, card, 16 << 30);
        let _ = fit::estimate_s(&s, fit::Rating::Fast);
    }
    if let Some(share) = ollama::on_card(text, "m") {
        assert!(share <= 100);
    }
    let _ = ollama::loaded_on_card(text);
    let _ = (ollama::sized(text), ollama::version(text));
});
