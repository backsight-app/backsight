//! The whisper.cpp edge: find the speech (Silero VAD), then turn it into text (Whisper).

use crate::cues::{Segment, Span, Token, add_pieces, join_speech, split_segment, to_clip_range};
use std::path::Path;
use whisper_rs::{
    DtwMode, DtwModelPreset, DtwParameters, FullParams, SamplingStrategy, WhisperContext, WhisperContextParameters,
    WhisperVadContext, WhisperVadContextParams, WhisperVadParams,
};

/// Why a run failed, so the caller can tell the user what to do.
#[derive(Debug)]
pub enum Error {
    /// A model file wouldn't load: damaged or not a model.
    Model(String),
    /// Whisper failed on this audio.
    Run(String),
}

fn path_str(p: &Path) -> Result<&str, Error> {
    p.to_str().ok_or_else(|| Error::Model(format!("{} is not a Unicode path", p.display())))
}

/// Transcribes `audio` (mono, 16 kHz) with the Whisper model at `model` and the VAD model at
/// `vad`, on `threads` threads. `loaded` runs once both models are in memory (to lower this
/// process's priority for the long part). `language` is a Whisper code such as `en`, or `auto`.
/// `prompt` (see [`prompt`]) tells Whisper how names are spelled.
/// Times are milliseconds from the start of `audio`; empty when nobody talks. Each segment is one
/// word when `each_word` (shorts show a few words at a time), else up to a caption line.
#[allow(clippy::too_many_arguments)]
pub fn transcribe(
    audio: &[f32],
    model: &Path,
    vad: &Path,
    language: &str,
    prompt: &str,
    threads: usize,
    each_word: bool,
    watch: Option<&crate::Listening>,
    loaded: impl FnOnce(),
) -> Result<Vec<Segment>, Error> {
    whisper_rs::install_logging_hooks(); // whisper.cpp's own console output, dropped
    // Checked once: the second run's language is the one Whisper heard, which may be any it knows.
    let language = language_code(language);
    let threads = threads as i32;
    // Word times from the attention heads (DTW): Whisper's own token times run a few hundred ms
    // late and loose. The preset must match the model, told by its file name.
    let mut ctx_params = WhisperContextParameters::default();
    ctx_params.dtw_parameters(DtwParameters {
        mode: DtwMode::ModelPreset { model_preset: dtw_preset(model) },
        ..DtwParameters::default()
    });
    let ctx = WhisperContext::new_with_params(path_str(model)?, ctx_params)
        .map_err(|e| Error::Model(format!("whisper model: {e}")))?;
    let mut state = ctx.create_state().map_err(|e| Error::Run(format!("whisper state: {e}")))?;
    let mut vad_params = WhisperVadContextParams::new();
    vad_params.set_n_threads(threads);
    vad_params.set_use_gpu(false);
    let mut vad =
        WhisperVadContext::new(path_str(vad)?, vad_params).map_err(|e| Error::Model(format!("VAD model: {e}")))?;
    loaded();

    if audio.is_empty() {
        return Ok(Vec::new());
    }
    // whisper-rs's `state.full` skips whisper.cpp's built-in VAD (that runs only in `whisper_full`),
    // so the speech is found and joined here.
    let found =
        vad.segments_from_samples(WhisperVadParams::new(), audio).map_err(|e| Error::Run(format!("VAD: {e}")))?;
    // Centiseconds to samples at 16 kHz.
    let spans: Vec<Span> = (0..found.num_segments())
        .filter_map(|i| Some((found.get_segment_start_timestamp(i)?, found.get_segment_end_timestamp(i)?)))
        .map(|(a, b)| ((a.max(0.0) * 160.0) as usize, ((b.max(0.0) * 160.0) as usize).min(audio.len())))
        .filter(|(a, b)| b > a)
        .collect();
    if spans.is_empty() {
        return Ok(Vec::new());
    }
    // Word by word (shorts) Whisper hears the speech in one piece: on joined stretches it can drop
    // a whole sentence at a window's start (measured on an edited video with music: kept from 6 of
    // 7 starts tried in one piece, lost from 4 of 9 joined). The stretches then only drop words
    // outside speech, which keeps their guard against words made up in music or silence.
    if !each_word {
        let speech = join_speech(audio, &spans);
        return listen(&ctx, &mut state, &spans, &speech, (language, prompt, threads, false), watch);
    }
    let piece = |from: usize, to: usize| (from.min(audio.len()), to.min(audio.len()));
    let (from, to) = piece(spans[0].0.saturating_sub(RATE / 2), spans[spans.len() - 1].1 + RATE / 2);
    let settings = (language, prompt, threads, true);
    let mut words = listen(&ctx, &mut state, &[(from, to)], &audio[from..to], settings, watch)?;
    let heard: Vec<(u64, u64)> =
        spans.iter().map(|&(a, b)| ((a * 1000 / RATE) as u64, (b * 1000 / RATE) as u64)).collect();
    let near =
        |ms: u64| heard.iter().any(|&(a, b)| a.saturating_sub(SPEECH_SLACK_MS) <= ms && ms <= b + SPEECH_SLACK_MS);
    words.retain(|w| near(w.start_ms));
    // Whisper sometimes gives up on the rest of a 30 s window (seen: 22 s of talk skipped). Speech
    // with no word for HOLE_MS is listened to again, all holes joined in one run, in the language
    // the first run heard (a few seconds are too little to guess it from).
    let holes = crate::cues::holes(&heard, &words, HOLE_MS);
    if holes.is_empty() {
        return Ok(words);
    }
    let ms = |t: u64| t as usize * RATE / 1000;
    let mut again: Vec<Span> = Vec::new();
    for &(h0, h1) in &holes {
        let (a, b) = piece(ms(h0.saturating_sub(SPEECH_SLACK_MS)), ms(h1 + SPEECH_SLACK_MS));
        match again.last_mut() {
            Some(last) if a <= last.1 => last.1 = last.1.max(b),
            _ => again.push((a, b)),
        }
    }
    let heard_language = whisper_rs::get_lang_str(state.full_lang_id_from_state()).unwrap_or(language);
    let language = if language == "auto" { heard_language } else { language };
    match listen(&ctx, &mut state, &again, &join_speech(audio, &again), (language, prompt, threads, true), None) {
        Ok(more) => {
            crate::cues::fill_holes(&mut words, more.into_iter().filter(|w| near(w.start_ms)).collect(), &holes)
        }
        // The first run's words still make captions.
        Err(e) => tracing::warn!("listening again to {} stretches without words failed: {e:?}", holes.len()),
    }
    Ok(words)
}

/// whisper.cpp's question "stop now?": the stop flag `data` points to.
unsafe extern "C" fn stop_asked(data: *mut std::ffi::c_void) -> bool {
    // SAFETY: `data` is the `AtomicBool` `listen` set, alive while whisper.cpp runs.
    unsafe { (*data.cast::<std::sync::atomic::AtomicBool>()).load(std::sync::atomic::Ordering::Relaxed) }
}

/// Whisper on `speech` (the clip's `spans` back to back), as segments in clip time: one word
/// each, or up to a caption line. `(language, prompt, threads, each_word)` as for [`transcribe`].
fn listen(
    ctx: &WhisperContext,
    state: &mut whisper_rs::WhisperState,
    spans: &[Span],
    speech: &[f32],
    (language, prompt, threads, each_word): (&str, &str, i32, bool),
    watch: Option<&crate::Listening>,
) -> Result<Vec<Segment>, Error> {
    let mut params = FullParams::new(SamplingStrategy::Greedy { best_of: 1 });
    // Kept to the end of this function, past `state.full`, which reads it.
    let stop = watch.map(|w| w.stop.clone());
    if let Some(w) = watch {
        use std::sync::atomic::Ordering::Relaxed;
        let percent = w.percent.clone();
        params.set_progress_callback_safe(move |p: i32| percent.store(p, Relaxed));
    }
    if let Some(stop) = &stop {
        // Not whisper-rs 0.16's `set_abort_callback_safe`: it calls the closure as the wrong type,
        // so whisper.cpp got random "stop" answers (errors -6 and -9 part way, measured on a
        // downloaded video). whisper.cpp reads the flag itself.
        // SAFETY: `stop_asked` only reads the `AtomicBool` the pointer points to, inside the `Arc`
        // held in `stop` until this function returns, after `state.full` (the only caller) ends.
        unsafe {
            params.set_abort_callback(Some(stop_asked));
            params.set_abort_callback_user_data(std::sync::Arc::as_ptr(stop).cast_mut().cast());
        }
    }
    params.set_n_threads(threads);
    params.set_language(Some(language));
    params.set_print_progress(false);
    params.set_print_realtime(false);
    params.set_print_special(false);
    params.set_print_timestamps(false);
    // No text carried over from an earlier run (within one clip, decoded text still feeds later windows).
    params.set_no_context(true);
    // shortcut: whisper-rs 0.16 has no setter for whisper.cpp's `carry_initial_prompt` (the prompt in
    // every window), so later text slowly pushes the prompt out; set it once whisper-rs has one.
    params.set_initial_prompt(prompt);
    params.set_suppress_nst(true);
    // Short segments with word-level times, split at spaces: caption-sized pieces, or one word each.
    params.set_token_timestamps(true);
    params.set_max_len(if each_word { 1 } else { crate::cues::LINE as i32 });
    params.set_split_on_word(true);
    state.full(params, speech).map_err(|e| Error::Run(format!("whisper: {e}")))?;

    // Whisper's times are centiseconds of the joined speech; special tokens (timestamps, end of
    // text) have ids from `eot` up.
    let eot = ctx.token_eot();
    let mut out = Vec::new();
    for s in state.as_iter() {
        let mut tokens = Vec::new();
        for i in 0..s.n_tokens() {
            let Some(t) = s.get_token(i) else { continue };
            if t.token_id() >= eot {
                continue;
            }
            let data = t.token_data();
            let bytes = t.to_bytes().map_err(|e| Error::Run(format!("token text: {e}")))?.to_vec();
            // DTW's time, when there is one, is where the token is heard.
            let start = if data.t_dtw >= 0 { data.t_dtw } else { data.t0 };
            tokens.push(Token {
                bytes,
                start_ms: start.max(0) as u64 * 10,
                end_ms: data.t1.max(start).max(0) as u64 * 10,
            });
        }
        if tokens.is_empty() {
            let text = s.to_str_lossy().map_err(|e| Error::Run(format!("segment text: {e}")))?.into_owned();
            let ms = |cs: i64| cs.max(0) as u64 * 10;
            let (start_ms, end_ms) = to_clip_range(spans, ms(s.start_timestamp()), ms(s.end_timestamp()));
            out.push(Segment { start_ms, end_ms, text, no_speech: s.no_speech_probability() });
        } else {
            add_pieces(&mut out, split_segment(spans, &tokens, s.no_speech_probability()));
        }
    }
    Ok(out)
}

/// The alignment heads of the model at `model` (`ggml-<size>[-q…].bin`); base for any other name.
fn dtw_preset(model: &Path) -> DtwModelPreset {
    let name = model.file_name().unwrap_or_default().to_string_lossy();
    let size = name.strip_prefix("ggml-").unwrap_or(&name);
    match () {
        _ if size.starts_with("large-v3-turbo") => DtwModelPreset::LargeV3Turbo,
        _ if size.starts_with("small") => DtwModelPreset::Small,
        _ => DtwModelPreset::Base,
    }
}

/// Speech with no word for this long is listened to again.
const HOLE_MS: u64 = 2000;
/// A word counts as said within this much of a stretch of speech (its time is a little off).
const SPEECH_SLACK_MS: u64 = 300;
/// Samples a second (16 kHz).
const RATE: usize = backsight_encode::media::SPEECH_RATE as usize;

/// The code Whisper is told: the setting's language (`de`) when `captionLanguages` in
/// `content/encoders.json` lists it, else `auto` (a hand-edited settings file can hold anything,
/// and Whisper fails every job on a code it doesn't know).
pub fn language_code(setting: &str) -> &str {
    let code = setting.trim();
    let listed =
        backsight_encode::catalog::Catalog::get().caption_languages.iter().any(|c| c.value.as_str() == Some(code));
    if listed { code } else { "auto" }
}

/// Whisper's initial prompt for `clip`: spells "Backsight" and, when the file is named after the
/// game (`<game> <YYYY-MM-DD HH.MM.SS>[ (n)].<ext>`), the game.
pub fn prompt(clip: &Path) -> String {
    let stem = clip.file_stem().unwrap_or_default().to_string_lossy();
    // Drop the ` (2)` that keeps a second save in the same second apart.
    let stem = match stem.rsplit_once(" (") {
        Some((head, n))
            if n.strip_suffix(')').is_some_and(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit())) =>
        {
            head
        }
        _ => &stem,
    };
    // `0` stands for any digit.
    let fits = |s: &str, shape: &str| {
        s.len() == shape.len()
            && s.bytes().zip(shape.bytes()).all(|(c, p)| if p == b'0' { c.is_ascii_digit() } else { c == p })
    };
    let game = stem.rsplit_once(' ').and_then(|(rest, time)| {
        let (game, date) = rest.rsplit_once(' ')?;
        let named = fits(date, "0000-00-00") && fits(time, "00.00.00") && game != "Backsight";
        named.then_some(game)
    });
    match game {
        Some(game) => format!("A Backsight clip of {game}."),
        None => "A Backsight clip.".into(),
    }
}

#[cfg(test)]
mod tests {
    use super::{language_code, prompt};
    use std::path::Path;

    #[test]
    fn the_chosen_language_is_what_whisper_is_told() {
        assert_eq!(
            ["de", " ja ", "auto", "", "German", "EN", "de;rm", "xx", "haw"].map(language_code),
            ["de", "ja", "auto", "auto", "auto", "auto", "auto", "auto", "auto"]
        );
    }

    #[test]
    fn prompt_names_the_game_from_the_file_name() {
        let p = |s: &str| prompt(Path::new(s));
        assert_eq!(p(r"C:\Videos\Valorant 2026-11-08 14.03.07.mp4"), "A Backsight clip of Valorant.");
        assert_eq!(p(r"C:\V\Rocket League 2026-01-02 09.15.40 (2).mkv"), "A Backsight clip of Rocket League.");
        assert_eq!(p(r"C:\V\Backsight 2026-11-08 14.03.07.mp4"), "A Backsight clip.", "no game known");
        assert_eq!(p(r"C:\V\my best play.mp4"), "A Backsight clip.", "renamed by the user");
        assert_eq!(p(r"C:\V\2026-11-08 14.03.07.mp4"), "A Backsight clip.", "no name before the time");
        assert_eq!(p(r"C:\V\Game 2026-11-08 14-03-07.mp4"), "A Backsight clip.", "not the time's shape");
    }

    /// Scores the captions of speech whose word times are known (`scripts/caption-timing.ps1` makes
    /// it with Windows' text-to-speech): how far each caption starts from its first word, and the
    /// words shown that were never said. Runs clean and over a loud music-like bed. A measuring tool
    /// (it prints the score); it fails only when a word caption starts over a second off.
    #[test]
    #[ignore = "needs the downloaded models; run scripts/caption-timing.ps1"]
    fn caption_timing_against_known_words() {
        let env = |k: &str| std::env::var(k).unwrap_or_else(|_| panic!("{k}: run scripts/caption-timing.ps1"));
        let models = std::path::PathBuf::from(env("BACKSIGHT_CAPTIONS_MODELS"));
        let wav = std::fs::read(env("BACKSIGHT_TIMING_WAV")).unwrap();
        let data = wav.windows(4).position(|w| w == b"data").expect("a WAV") + 8;
        let speech: Vec<f32> =
            wav[data..].as_chunks::<2>().0.iter().map(|b| i16::from_le_bytes(*b) as f32 / 32768.0).collect();
        let truth: Vec<(u64, String)> = std::fs::read_to_string(env("BACKSIGHT_TIMING_WORDS"))
            .unwrap()
            .lines()
            .filter_map(|l| l.split_once('\t'))
            .map(|(ms, w)| (ms.parse().unwrap(), norm(w)))
            .filter(|(_, w)| !w.is_empty())
            .collect();
        let mut truth = truth;
        truth.sort_by_key(|t| t.0); // the speech events can arrive out of order
        for (bed, each_word) in [(0.0, false), (0.0, true), (0.06, true), (0.15, true)] {
            // Two seconds of lead-in, then the speech; the bed is chords on a beat with hiss.
            let lead = 2 * backsight_encode::media::SPEECH_RATE as usize;
            let mut audio = vec![0.0; lead];
            audio.extend_from_slice(&speech);
            for (i, x) in audio.iter_mut().enumerate() {
                let t = i as f32 / backsight_encode::media::SPEECH_RATE as f32;
                let root = [110.0, 146.8, 130.8, 98.0][(t / 2.0) as usize % 4];
                let chord: f32 = [1.0, 1.26, 1.5].iter().map(|r| (std::f32::consts::TAU * root * r * t).sin()).sum();
                let beat = (-(t % 0.5) * 30.0).exp() * (std::f32::consts::TAU * 60.0 * t).sin();
                let hiss = ((i as u32).wrapping_mul(2_654_435_761) >> 16) as f32 / 32768.0 - 1.0;
                *x += bed * (chord / 3.0 + beat + 0.3 * hiss);
            }
            let started = std::time::Instant::now();
            let model = std::env::var("BACKSIGHT_TIMING_MODEL").unwrap_or(crate::model::WHISPER.name.into());
            let said = super::transcribe(
                &audio,
                &models.join(model),
                &models.join(crate::model::VAD.name),
                "en",
                "A Backsight clip.",
                4,
                each_word,
                None,
                || {},
            )
            .unwrap();
            let cues = if each_word { crate::cues::word_cues(&said) } else { crate::cues::cues(&said) };
            let truth: Vec<(u64, String)> = truth.iter().map(|(ms, w)| (ms + 2000, w.clone())).collect();
            let score = score(&truth, &cues);
            assert!(!each_word || score.1.abs() <= 1000, "a word caption is over a second off: {}", score.0);
            println!("bed {bed}, each word {each_word}: {} in {:.1?}", score.0, started.elapsed());
            for c in &cues {
                println!("  {:>6} {:>6} {}", c.start_ms, c.end_ms, c.lines.join(" / "));
            }
        }
    }

    /// Words of real speech heard by each model in `BACKSIGHT_COMPARE_MODELS` (comma-separated
    /// file names in `BACKSIGHT_CAPTIONS_MODELS`), for `BACKSIGHT_COMPARE_VIDEO` from
    /// `BACKSIGHT_COMPARE_START` ms for 30 s, side by side with the time each took.
    #[test]
    #[ignore = "needs the models and a video"]
    fn compare_models_on_real_speech() {
        let env = |k: &str| std::env::var(k).unwrap_or_else(|_| panic!("{k} not set"));
        let models = std::path::PathBuf::from(env("BACKSIGHT_CAPTIONS_MODELS"));
        let video = std::path::PathBuf::from(env("BACKSIGHT_COMPARE_VIDEO"));
        let start: u64 = env("BACKSIGHT_COMPARE_START").parse().unwrap();
        let audio = backsight_encode::media::read_speech_range(&video, None, (start, start + 30_000)).unwrap();
        for model in env("BACKSIGHT_COMPARE_MODELS").split(',') {
            let started = std::time::Instant::now();
            let said = super::transcribe(
                &audio,
                &models.join(model),
                &models.join(crate::model::VAD.name),
                "en",
                "",
                // The app's thread count, so the times are what users see.
                crate::threads_for(std::thread::available_parallelism().map_or(1, |n| n.get())),
                true,
                None,
                || {},
            )
            .unwrap();
            let text: Vec<String> = crate::cues::word_cues(&said).iter().map(|c| c.lines.join(" ")).collect();
            println!("== {model} in {:.1?}: {}", started.elapsed(), text.join(" | "));
        }
    }

    #[test]
    fn the_word_timing_preset_follows_the_model_file() {
        use super::{DtwModelPreset, dtw_preset};
        use crate::model::{BEST, BETTER, WHISPER};
        let preset = |name: &str| dtw_preset(std::path::Path::new(name));
        assert!(matches!(preset(WHISPER.name), DtwModelPreset::Base));
        assert!(matches!(preset(BETTER.name), DtwModelPreset::Small));
        assert!(matches!(preset(BEST.name), DtwModelPreset::LargeV3Turbo));
    }

    fn norm(w: &str) -> String {
        w.chars().filter(|c| c.is_alphanumeric()).flat_map(char::to_lowercase).collect()
    }

    /// The score: caption starts against their first word's true start (median and worst, ms), and
    /// the words shown but never said / said but never shown (matched in order, longest common run).
    fn score(truth: &[(u64, String)], cues: &[crate::cues::Cue]) -> (String, i64) {
        let shown: Vec<(usize, String)> = cues
            .iter()
            .enumerate()
            .flat_map(|(i, c)| {
                c.lines
                    .join(" ")
                    .split_whitespace()
                    .map(norm)
                    .filter(|w| !w.is_empty())
                    .map(move |w| (i, w))
                    .collect::<Vec<_>>()
            })
            .collect();
        let (n, m) = (truth.len(), shown.len());
        let mut lcs = vec![vec![0u16; m + 1]; n + 1];
        for i in (0..n).rev() {
            for j in (0..m).rev() {
                lcs[i][j] =
                    if truth[i].1 == shown[j].1 { lcs[i + 1][j + 1] + 1 } else { lcs[i + 1][j].max(lcs[i][j + 1]) };
            }
        }
        let (mut i, mut j, mut matched) = (0, 0, vec![None; m]);
        while i < n && j < m {
            if truth[i].1 == shown[j].1 {
                matched[j] = Some(i);
                (i, j) = (i + 1, j + 1);
            } else if lcs[i + 1][j] >= lcs[i][j + 1] {
                i += 1;
            } else {
                j += 1;
            }
        }
        let extra: Vec<&str> =
            shown.iter().zip(&matched).filter(|(_, m)| m.is_none()).map(|(w, _)| w.1.as_str()).collect();
        let found = matched.iter().flatten().count();
        // Each caption's first shown word that was said.
        let mut errors: Vec<i64> = cues
            .iter()
            .enumerate()
            .filter_map(|(c, cue)| {
                let j = shown.iter().position(|(k, _)| *k == c)?;
                let t = matched[j]?;
                Some(cue.start_ms as i64 - truth[t].0 as i64)
            })
            .collect();
        errors.sort_by_key(|e| e.abs());
        let median = errors.get(errors.len() / 2).copied().unwrap_or(0);
        let worst = errors.last().copied().unwrap_or(0);
        let late = errors.iter().filter(|e| e.abs() > 200).count();
        let text = format!(
            "{} cues, start error median {median} ms, worst {worst} ms, {late} off by > 200 ms; {} never said {extra:?}; {} of {n} words missed",
            cues.len(),
            extra.len(),
            n - found
        );
        (text, worst)
    }
}
