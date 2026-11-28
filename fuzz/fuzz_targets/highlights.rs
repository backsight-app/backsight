#![no_main]
//! The highlights files and lines: the search process's stdout (also a kept result), a words file,
//! a `saves.json`, a sheet or parts file, and the window's sheet key. The first byte says how many
//! parts the video was split into (0-3), then each part's length (up to about 27 minutes: hours of levels are
//! fast natively, 0.14 s for 4 hours, but too slow instrumented) in 2 bytes.
use backsight_engine::fuzz;
use libfuzzer_sys::fuzz_target;

fuzz_target!(|data: &[u8]| {
    let Some((&n, rest)) = data.split_first() else { return };
    let n = usize::from(n % 4);
    if rest.len() < n * 2 {
        return;
    }
    let (lengths, rest) = rest.split_at(n * 2);
    let durations: Vec<u64> = lengths.chunks(2).map(|b| u64::from(u16::from_le_bytes([b[0], b[1]])) * 25).collect();
    let Ok(text) = std::str::from_utf8(rest) else { return };
    fuzz::highlights(text, &durations);
});
