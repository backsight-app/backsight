#![no_main]
//! The downloader's readers of what yt-dlp prints (ADR 0024): its progress lines, its `-J`
//! video details and its error text, and the file name made from a title Backsight doesn't control.
use backsight_engine::download;
use libfuzzer_sys::fuzz_target;

fuzz_target!(|data: &[u8]| {
    let Ok(text) = std::str::from_utf8(data) else { return };
    for line in text.lines() {
        if let Some(p) = download::progress(line) {
            assert!(p.speed.is_none_or(|s| s.is_finite() && s >= 0.0));
        }
    }
    if let Some(info) = download::info(text) {
        assert!(!info.formats.is_empty() && info.tags.len() <= 100);
        let name = download::file_name(&info.title, &info.id);
        assert!(name.ends_with(".mp4"));
    }
    let _ = download::fault(text);
    let (title, id) = text.split_once('\n').unwrap_or((text, ""));
    let name = download::file_name(title, id);
    let stem = name.strip_suffix(".mp4").expect("ends with .mp4");
    assert!(!stem.is_empty() && !stem.ends_with(['.', ' ']), "{name:?}");
    assert!(!name.chars().any(|c| c.is_control() || r#"<>:"/\|?*"#.contains(c)), "{name:?}");
    assert!(!download::is_link(text) || !text.trim().contains(char::is_whitespace));
});
