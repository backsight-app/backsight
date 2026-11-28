#![no_main]
//! A short's files and lines Backsight doesn't fully control: the record of shorts not made yet
//! (`shorts-jobs.json`), one request (the making process's argument, also what the window sends),
//! the remembered webcam boxes (`facecams.json`), the making process's stdout, the record of
//! vertical clips not made yet (`vertical-jobs.json`), and a clip's captions file read back for a
//! short's words. The first 16 bytes pick the short's start and length.
use backsight_engine::fuzz;
use libfuzzer_sys::fuzz_target;

fuzz_target!(|data: &[u8]| {
    let Some((times, rest)) = data.split_first_chunk::<16>() else { return };
    let Ok(text) = std::str::from_utf8(rest) else { return };
    let start_ms = u64::from_le_bytes(times[..8].try_into().unwrap());
    let len_ms = u64::from_le_bytes(times[8..].try_into().unwrap());
    fuzz::shorts(text, start_ms, len_ms);
    fuzz::vertical_jobs(text);
});
