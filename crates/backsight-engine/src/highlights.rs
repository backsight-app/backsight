//! Finding highlights in a recording (ADR 0018): the job, run in its own low-priority process
//! (`backsight.exe --find-highlights <seconds> <no|words|any> <part>...`), what it found, kept in
//! `%APPDATA%\Backsight\highlights`, the moments clips were saved during a recording, which files
//! a split recording has, and the after-recording to-do list.

mod live;
pub mod models;

pub use live::{Live, Stage};

use crate::system;
use backsight_ai::Helper as _;
use backsight_encode::media;
use backsight_highlights::{Ask, Moment, STEP_MS, Track, find, sources};
use backsight_knowledge::learn::stage as kb_stage;
use live::Board;
use serde::{Deserialize, Serialize};
use std::{
    fs, io,
    os::windows::process::CommandExt,
    path::{Path, PathBuf},
    process::{Command, Stdio},
    time::{Duration, Instant, UNIX_EPOCH},
};

/// The start mode that runs one search.
pub const CHILD_FLAG: &str = "--find-highlights";
/// At most this many moments are offered.
pub const MOST: usize = 10;
/// Bumped when results found by an older Backsight should be found again.
const VERSION: u32 = 2;
/// The child's answer line starts with one of these.
const FOUND: &str = "FOUND ";
const FAILED: &str = "FAILED ";
/// Backsight's own picks, printed before the AI helper is asked: a search stopped while it waits
/// for the helper (a recording starting, the time limit) still gives them, and the helper isn't
/// asked again by itself.
const OWN: &str = "OWN ";
/// How far the search is, 0-100.
const PROGRESS: &str = "PROGRESS ";
/// What it is doing, as [`Live`] JSON.
const LIVE: &str = "LIVE ";
/// A line for Backsight's own log (timings, never words said or keys).
const LOG: &str = "LOG ";
/// Between two heavy steps the child asks to go on and waits for a line on its stdin, so a clip's
/// captions or a vertical clip can go first (decisions 2 and 11).
const NEXT: &str = "NEXT?";
/// A learning stage done: its bit (`backsight_knowledge::learn::stage`).
const STAGE: &str = "STAGE ";

/// What a search says while it works (its progress goes on its [`Board`]).
pub enum Step<'a> {
    Own(&'a [Found]),
    /// Between two heavy steps: the call to say returns once the next may start.
    Between,
    /// A line for Backsight's log.
    Log(&'a str),
}

/// What a search found in one file.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Found {
    pub version: u32,
    pub source: PathBuf,
    /// The file as it was when searched: a changed file is searched again.
    pub size: u64,
    pub modified_ms: u64,
    pub duration_ms: u64,
    /// The length asked for.
    pub length_ms: u64,
    pub moments: Vec<Moment>,
    /// What the optional AI helper did (ADR 0020); missing from older results.
    #[serde(default)]
    pub helper: Option<Helped>,
    /// What the knowledge bank changed in Backsight's own picks (the lead-in); missing from older results.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub used: Vec<backsight_knowledge::Used>,
}

/// How far a search may go with the AI helper (`--find-highlights <file> <seconds> <mode>`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Helping {
    /// Not at all.
    No,
    /// Read what was said; ask the helper only when it is on this PC or the home network (an
    /// online one first shows the user how many words it would get).
    Words,
    /// Ask any helper: the user pressed Ask.
    Any,
}

impl Helping {
    fn arg(self) -> &'static str {
        match self {
            Helping::No => "no",
            Helping::Words => "words",
            Helping::Any => "any",
        }
    }
}

/// What the AI helper did for one search.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Helped {
    /// The service's id and name.
    pub provider: String,
    pub name: String,
    /// Words said that it gets (or got).
    pub words: usize,
    pub asked: bool,
    /// Its picks, best first; empty: Backsight's own picks stand.
    pub picks: Vec<backsight_ai::Pick>,
    /// Why there are no picks of its own, in plain words.
    pub note: Option<String>,
    /// What the knowledge bank (ADR 0022) changed in what it was told; missing from older results.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub used: Vec<backsight_knowledge::Used>,
}

/// One part's sound, markers and saved-clip moments, in its own time.
struct Sound {
    tracks: Vec<Track>,
    markers_ms: Vec<u64>,
    saves_ms: Vec<u64>,
    duration_ms: u64,
}

/// Fills the time before a part whose levels came up short.
const SILENT_DB: f32 = -120.0;

/// The AI helper in `settings`, at its address, and whether it keeps the words on this PC or the
/// home network (keyed kinds at a home address, a proxy, and Ollama's cloud models send them online).
fn helper_of(settings: &backsight_config::Settings) -> Option<(backsight_ai::Provider, String, bool)> {
    let sh = &settings.shorts;
    let provider = backsight_ai::provider(&sh.ai_provider)?;
    let address = if sh.ai_address.trim().is_empty() { provider.address.clone() } else { sh.ai_address.clone() };
    let local = backsight_ai::runs_here(&provider, &address, &sh.ai_model);
    Some((provider, address, local))
}

/// The stages a search goes through with `settings` (`None`: no AI helper) as far as `helping` allows.
fn plan(settings: Option<&backsight_config::Settings>, helping: Helping) -> Vec<Stage> {
    let mut stages = vec![Stage::Sound];
    if let Some((provider, _, local)) = settings.and_then(helper_of) {
        stages.push(Stage::Listen);
        if helping == Helping::Any || local {
            if provider.kind == backsight_ai::Kind::Ollama {
                stages.push(Stage::Load);
            }
            stages.push(Stage::Ask);
        }
    }
    stages.push(Stage::Check);
    stages
}

/// Searches the `parts` of one recording (one file, or the parts it was split into, in order) in
/// this process for moments `length_ms` long, as one video (decision 3), then asks the AI helper
/// as far as `helping` allows, telling `board` how far it is. One result per part, each moment in
/// the part that holds it.
pub fn search(
    parts: &[PathBuf],
    length_ms: u64,
    helping: Helping,
    board: &Board,
    say: &dyn Fn(Step),
) -> Result<Vec<Found>, String> {
    let mut founds = Vec::new();
    let mut counts = Vec::new();
    for path in parts {
        let name = path.file_name().unwrap_or_default().to_string_lossy().into_owned();
        let (size, modified_ms) = stamp(path).ok_or_else(|| format!("Backsight can't find \"{name}\" any more."))?;
        let info = media::probe(path).map_err(|e| unreadable(path, e))?;
        let duration_ms = info.duration_ms.ok_or_else(|| unreadable(path, "no length".into()))?;
        if info.audio_tracks == 0 {
            return Err(format!("\"{name}\" has no sound, and Backsight finds highlights by their sound."));
        }
        let source = path.clone();
        founds.push(Found {
            version: VERSION,
            source,
            size,
            modified_ms,
            duration_ms,
            length_ms,
            moments: vec![],
            helper: None,
            used: Vec::new(),
        });
        counts.push(info.audio_tracks as usize);
    }
    let Some(&audio_tracks) = counts.first() else {
        return Err(format!("usage: {CHILD_FLAG} <seconds> <mode> <file>..."));
    };
    let settings = (helping != Helping::No).then(backsight_config::Settings::load).and_then(Result::ok);
    board.plan(plan(settings.as_ref(), helping));
    board.stage(Stage::Sound);
    let started = Instant::now();
    let (units, mut done) = (counts.iter().sum::<usize>() as u64, 0);
    let mut sounds = Vec::new();
    for (f, &count) in founds.iter().zip(&counts) {
        let mut tracks = Vec::new();
        for (i, source) in sources(count).into_iter().enumerate() {
            tracks.push(Track {
                source,
                levels: media::audio_levels(&f.source, i).map_err(|e| unreadable(&f.source, e))?,
            });
            done += 1;
            board.frac(done as f64 / units as f64);
        }
        // A file whose chapters can't be read still has its sound.
        let markers_ms = media::chapters(&f.source).unwrap_or_default();
        sounds.push(Sound { tracks, markers_ms, saves_ms: saves_of(&f.source), duration_ms: f.duration_ms });
    }
    let (tracks, markers, saves, total_ms) = join(&sounds);
    say(Step::Log(&format!(
        "highlights: the sound of {:.1} min read in {:.1} s",
        total_ms as f64 / 60_000.0,
        started.elapsed().as_secs_f64()
    )));
    // Opens as the short videos of the game added on the Learn page do, once 3 of them say.
    let learned = founds.first().and_then(|f| crate::knowledge::learned_lead(&f.source));
    let lead_ms = learned.as_ref().map_or(backsight_highlights::LEAD_IN_MS, |(ms, _)| *ms);
    let moments = find(&tracks, &markers, &saves, total_ms, Ask { length_ms, most: MOST, lead_ms });
    // Said only when the learned lead-in changed where a moment opens.
    let starts = |m: &[backsight_highlights::Moment]| m.iter().map(|m| m.start_ms).collect::<Vec<_>>();
    if let Some((_, used)) = learned.filter(|_| {
        let usual = find(
            &tracks,
            &markers,
            &saves,
            total_ms,
            Ask { length_ms, most: MOST, lead_ms: backsight_highlights::LEAD_IN_MS },
        );
        starts(&usual) != starts(&moments)
    }) {
        founds.iter_mut().for_each(|f| f.used = vec![used.clone()]);
    }
    let durations: Vec<u64> = founds.iter().map(|f| f.duration_ms).collect();
    for m in &moments {
        let (i, start_ms, end_ms) = place(&durations, m.start_ms, m.end_ms);
        founds[i].moments.push(Moment { start_ms, end_ms, ..m.clone() });
    }
    if let Some(settings) = &settings {
        say(Step::Own(&founds));
        if let Some(helped) = help(&founds, &moments, &markers, audio_tracks, helping, settings, board, say) {
            for (i, f) in founds.iter_mut().enumerate() {
                let picks = helped.picks.iter().filter_map(|p| {
                    let (j, start_ms, end_ms) = place(&durations, p.start_ms, p.end_ms);
                    (j == i).then(|| backsight_ai::Pick { start_ms, end_ms, ..p.clone() })
                });
                f.helper = Some(Helped { picks: picks.collect(), ..helped.clone() });
            }
        }
    }
    board.stage(Stage::Check);
    Ok(founds)
}

fn unreadable(path: &Path, e: String) -> String {
    tracing::warn!("highlights: can't read {}: {e}", path.display());
    let name = path.file_name().unwrap_or_default().to_string_lossy();
    format!("Backsight couldn't read the sound of \"{name}\", so it can't find highlights in it.")
}

/// The parts' sound one after another as one video: its tracks, markers, saved-clip moments and
/// length. Each part's levels start at the step its start falls in (cutting off the one before it,
/// or padded with silence when that came up short), so the levels stay within a step of the time.
fn join(sounds: &[Sound]) -> (Vec<Track>, Vec<u64>, Vec<u64>, u64) {
    let mut tracks: Vec<Track> = sounds
        .first()
        .map_or_else(Vec::new, |s| s.tracks.iter().map(|t| Track { source: t.source, levels: Vec::new() }).collect());
    let (mut markers, mut saves, mut offset) = (Vec::new(), Vec::new(), 0u64);
    for s in sounds {
        let at = (offset / STEP_MS) as usize;
        for (joined, part) in tracks.iter_mut().zip(&s.tracks) {
            joined.levels.resize(at, SILENT_DB);
            joined.levels.extend_from_slice(&part.levels);
        }
        markers.extend(s.markers_ms.iter().map(|m| m + offset));
        saves.extend(s.saves_ms.iter().map(|m| m + offset));
        offset += s.duration_ms;
    }
    (tracks, markers, saves, offset)
}

/// The part of a video split into parts `durations_ms` long that holds most of `start..end`
/// (times in the whole video), and the times in that part.
// shortcut: a moment crossing a split is moved inside the part holding most of it (shortened only
// when that part is shorter), upgrade to joining the parts in the short if users ask for it.
fn place(durations_ms: &[u64], start_ms: u64, end_ms: u64) -> (usize, u64, u64) {
    let mut offset = 0u64;
    let mut best = (0, (0, false), 0); // (part, (overlap, holds the start), its offset)
    for (i, &d) in durations_ms.iter().enumerate() {
        let part_end = offset.saturating_add(d);
        let key = (end_ms.min(part_end).saturating_sub(start_ms.max(offset)), (offset..part_end).contains(&start_ms));
        if i == 0 || key > best.1 {
            best = (i, key, offset);
        }
        offset = part_end;
    }
    let (i, _, offset) = best;
    let d = durations_ms.get(i).copied().unwrap_or(u64::MAX);
    let length = end_ms.saturating_sub(start_ms).min(d);
    let start = start_ms.saturating_sub(offset).min(d - length);
    (i, start, start + length)
}

/// The words of one transcribing step: a clip saved meanwhile waits at most this long for its
/// captions (they run in another process at the same low priority).
const WORDS_PIECE_MS: u64 = 5 * 60_000;
const NO_CAPTIONS: &str = "The AI helper needs to know what was said: download captions on the Audio page first. These are Backsight's own picks.";

/// What the helper is told `source` is: the kind of video saved for its game, by the same name the
/// sheet saves it under ([`crate::knowledge::game`]); empty when none was chosen.
pub(crate) fn kind_told(source: &Path, settings: &backsight_config::Settings) -> String {
    let game = settings.general.video_dir().map(|_| crate::knowledge::game(source));
    let kind = game.as_deref().and_then(crate::shorts::video_kind_of).unwrap_or_default();
    backsight_encode::Catalog::get().video_kind(&kind).ai.clone()
}

/// Asks the AI helper in `sh.ai_provider` about the video made of the parts `founds` (`moments`
/// and `markers_ms` in the whole video's time), as far as `helping` allows. `None` when no helper
/// is set up. Its picks are in the whole video's time.
#[allow(clippy::too_many_arguments)]
fn help(
    founds: &[Found],
    moments: &[Moment],
    markers_ms: &[u64],
    audio_tracks: usize,
    helping: Helping,
    settings: &backsight_config::Settings,
    board: &Board,
    say: &dyn Fn(Step),
) -> Option<Helped> {
    let first = founds.first()?;
    let (sh, language) = (&settings.shorts, settings.audio.captions_language.as_str());
    let (provider, address, local) = helper_of(settings)?;
    let mut helped = Helped {
        provider: provider.id.clone(),
        name: provider.name.clone(),
        words: 0,
        asked: false,
        picks: Vec::new(),
        note: None,
        used: Vec::new(),
    };
    let will_ask = helping == Helping::Any || local;
    // A helper that can't be reached is found out before minutes of reading the words.
    if will_ask {
        let key = if provider.key {
            backsight_ai::key_for(&provider, &address, crate::credentials::get(&provider.id))
        } else {
            None
        };
        let reached =
            backsight_ai::connect_quick(&provider, sh.ai_model.trim(), &address, key).and_then(|s| s.models());
        if let Err(e) = reached
            && unreachable(&e)
        {
            tracing::warn!("highlights: the {} helper can't be reached: {e:?}", provider.id);
            helped.asked = true;
            helped.note = Some(format!("{e} These are Backsight's own picks."));
            return Some(helped);
        }
    }
    let total_ms = founds.iter().map(|f| f.duration_ms).sum::<u64>().max(1);
    let mut said = Vec::new();
    let mut offset = 0;
    for f in founds {
        match said_in(f, audio_tracks, language, &[], (offset, total_ms), board, say) {
            Ok(part) => {
                crate::knowledge::learn_words(
                    &f.source,
                    &crate::knowledge::segments(&part),
                    crate::shorts::speech_track(audio_tracks).is_some(),
                );
                said.extend(in_whole(part, offset));
            }
            Err(note) => {
                helped.note = Some(note.into());
                return Some(helped);
            }
        }
        offset += f.duration_ms;
    }
    // What the knowledge bank knows of the game: its voice lines are never sent (so never picked or
    // hooked on), and a short note sized to the model. An empty bank changes nothing.
    let brief = crate::knowledge::brief(&first.source);
    let (said, left_out) =
        crate::knowledge::without_voice_lines(said, |s| s.text.as_str(), &brief, "what the AI helper reads");
    // Any model on this PC (Ollama, LM Studio) gets the small note: its text room is small.
    let room = local.then_some(backsight_knowledge::brief::OLLAMA_CTX);
    // With a microphone track of its own only its words go online; the note's names and phrases may
    // have been heard in the game sound (friends on voice chat), so an online helper gets none then.
    // Decided by the file, not the setting: a recording made before separate tracks has only the mix.
    let (known, told) = if !local && crate::shorts::speech_track(audio_tracks).is_none() {
        (String::new(), Vec::new())
    } else {
        brief.note(backsight_knowledge::brief::words_for(room))
    };
    helped.used.extend(left_out);
    let ask = backsight_ai::Ask {
        known,
        video_kind: kind_told(&first.source, settings),
        // The game chosen on the Learn page, else the one Backsight's name for the file says.
        game: crate::knowledge::chosen(&first.source)
            .map(|(game, _)| game)
            .or_else(|| backsight_captions::game_of(&first.source)),
        duration_ms: offset,
        length_ms: first.length_ms,
        most: MOST,
        markers_ms: markers_ms.to_vec(),
        candidates: moments.iter().map(candidate).collect(),
        said,
    };
    helped.words = backsight_ai::request::words(&ask);
    // Nothing is sent online without the user's go-ahead, which shows them this word count.
    if !will_ask {
        return Some(helped);
    }
    // A helper on this PC can take minutes: a waiting clip's captions or vertical clip go first.
    say(Step::Between);
    helped.asked = true;
    helped.used.extend(told);
    let key = if provider.key {
        backsight_ai::key_for(&provider, &address, crate::credentials::get(&provider.id))
    } else {
        None
    };
    let mut speeds = live::Speeds::load();
    let mut spilled = None;
    let picks = backsight_ai::connect(&provider, sh.ai_model.trim(), &address, key).and_then(|mut service| {
        // "Best available": the smartest model that fits this PC; the user's own choice stays.
        if service.model.is_empty() {
            service.model = models::best(&service)?;
        }
        let speed_key = live::ai_key(&provider.id, &service.model);
        let mut speed = speeds.ai.get(&speed_key).copied().unwrap_or_default();
        // A model seen to read slowly gets longer to start answering, up to half an hour.
        let first = Duration::from_secs_f64((speed.first_s * 3.0).clamp(0.0, 1800.0));
        let service = service.with_patience(first)?;
        board.asking(&service.model, local, speed);
        let picks = service.pick_some_live(&ask, &mut |part, parts, heard| {
            board.heard(part, parts, &heard);
            let what = format!("highlights: {} {}, part {} of {parts}", provider.id, service.model, part + 1);
            match heard {
                backsight_ai::Heard::Loaded { ms } => {
                    say(Step::Log(&format!("{what}: model loaded in {:.1} s", ms as f64 / 1000.0)));
                    // Already in memory: no load measured.
                    if ms > 2_000 {
                        speed.load_s = live::blend(speed.load_s, ms as f64 / 1000.0);
                    }
                }
                backsight_ai::Heard::Answered { first_ms, ms, chunks } => {
                    let writing = ms.saturating_sub(first_ms) as f64 / 1000.0;
                    say(Step::Log(&format!(
                        "{what}: first words after {:.1} s, {chunks} pieces in {writing:.1} s, {:.1} s in all",
                        first_ms as f64 / 1000.0,
                        ms as f64 / 1000.0
                    )));
                    if chunks >= 10 && writing > 0.0 {
                        speed.first_s = live::blend(speed.first_s, first_ms as f64 / 1000.0);
                        speed.chunks = live::blend(speed.chunks, chunks as f64);
                        speed.chunks_per_s = live::blend(speed.chunks_per_s, chunks as f64 / writing);
                    }
                }
                backsight_ai::Heard::Asking { retry: true } => say(Step::Log(&format!("{what}: asked once more"))),
                _ => {}
            }
        });
        // Still loaded after answering: how much of it fit on the graphics card (remembered: it
        // beats the estimate next time).
        let share = service.on_card();
        speed.on_card = share.or(speed.on_card);
        speeds.ai.insert(speed_key, speed);
        if let Some(share) = share {
            say(Step::Log(&format!("highlights: {} is {share} % on the graphics card", service.model)));
            // 0: no graphics card Ollama can use, where a smaller model doesn't help that way.
            if (1..SPILL_PERCENT).contains(&share) {
                spilled = Some((service.model.clone(), share));
            }
        }
        picks
    });
    speeds.save();
    board.stage(Stage::Check);
    match picks {
        Ok((picks, failed)) if !picks.is_empty() => {
            if let Some(e) = failed {
                tracing::warn!("highlights: the {} helper failed on part of the video: {e:?}", provider.id);
                helped.note = Some(format!("The AI helper skipped part of the video. {e}"));
            }
            helped.picks = picks;
        }
        // Stopped partway with nothing picked yet: most of the video wasn't looked at.
        Ok((_, Some(e))) => {
            tracing::warn!("highlights: the {} helper failed partway: {e:?}", provider.id);
            helped.note = Some(format!("{e} These are Backsight's own picks."));
        }
        Ok(_) => helped.note = Some("The AI helper found nothing better. These are Backsight's own picks.".into()),
        Err(e) => {
            tracing::warn!("highlights: the {} helper failed: {e:?}", provider.id);
            helped.note = Some(format!("{e} These are Backsight's own picks."));
        }
    }
    if let Some((model, share)) = spilled {
        let tip = spill_note(&model, share);
        helped.note = Some(helped.note.take().map_or(tip.clone(), |n| format!("{n} {tip}")));
    }
    Some(helped)
}

/// One part's words (from its words file) in the whole video's time, the part starting at `offset`.
fn in_whole(part: Vec<backsight_ai::Said>, offset: u64) -> impl Iterator<Item = backsight_ai::Said> {
    part.into_iter().map(move |s| backsight_ai::Said {
        start_ms: s.start_ms.saturating_add(offset),
        end_ms: s.end_ms.saturating_add(offset),
        text: s.text,
    })
}

/// Every reader of the highlights files and lines on `text`, for `fuzz/`: the search process's
/// stdout (its results, also a kept `<key>.json`), a words file, a `saves.json`, a sheet or parts
/// file, and the window's sheet key, for a video split into parts `durations_ms` long.
#[cfg(fuzzing)]
pub(crate) fn fuzz(text: &str, durations_ms: &[u64]) {
    let _ = (progress(text), live(text), log_line(text), asks_next(text), sheet_key(text));
    let founds = match answer(text) {
        Some(Ok(founds)) => founds,
        _ => serde_json::from_str::<Found>(text).into_iter().collect(),
    };
    let durations = if durations_ms.is_empty() { &[60_000][..] } else { durations_ms };
    for f in &founds {
        let picks = f.helper.iter().flat_map(|h| &h.picks).map(|p| (p.start_ms, p.end_ms));
        for (start, end) in f.moments.iter().map(|m| (m.start_ms, m.end_ms)).chain(picks) {
            let (i, s, e) = place(durations, start, end);
            assert!(i < durations.len() && s <= e && e <= durations[i], "{start}..{end} -> {i} {s}..{e}");
        }
        f.moments.iter().for_each(|m| drop(candidate(m)));
    }
    if let Ok(w) = serde_json::from_str::<Words>(text) {
        let _ = in_whole(w.said, durations.iter().sum()).count();
    }
    if let Ok(saves) = serde_json::from_str::<Vec<u64>>(text) {
        let split = split_saves(durations, &saves);
        assert_eq!(split.iter().map(Vec::len).sum::<usize>(), saves.len());
        let sounds: Vec<Sound> = durations
            .iter()
            .zip(split)
            .map(|(&d, saves_ms)| Sound {
                tracks: vec![Track {
                    source: backsight_highlights::Source::Mix,
                    levels: vec![-30.0; (d / STEP_MS) as usize],
                }],
                markers_ms: Vec::new(),
                saves_ms,
                duration_ms: d,
            })
            .collect();
        let (tracks, markers, saves, total_ms) = join(&sounds);
        for m in find(&tracks, &markers, &saves, total_ms, Ask { length_ms: 30_000, most: MOST, lead_ms: 5_000 }) {
            assert!(m.start_ms <= m.end_ms && m.end_ms <= total_ms, "{m:?}");
        }
    }
    if let Ok(v) = serde_json::from_str::<serde_json::Value>(text) {
        let _ = v.get("sheet");
        let _ = v.get("source").and_then(|s| s.as_str()).map(PathBuf::from);
        if let Some(Ok(parts)) = v.get("parts").map(|p| serde_json::from_value::<Vec<PathBuf>>(p.clone())) {
            let _ = parts.iter().filter(|p| same_video(p, Path::new(text))).count();
        }
    }
}

/// Errors that asking again later in the same search can't fix: no point reading the words first.
/// Not a refused key: a key may be allowed to ask but not to list models.
fn unreachable(e: &backsight_ai::Error) -> bool {
    use backsight_ai::Error::*;
    matches!(e, NotRunning | Unreachable | Address(_) | NoKey | NoModels | NotService | NoCredit)
}

/// One of Backsight's own picks for the helper, its reasons in the words the Library shows.
fn candidate(m: &Moment) -> backsight_ai::Candidate {
    let words = backsight_ai::answer::encoders_json();
    let reasons = m
        .reasons
        .iter()
        .filter_map(|r| serde_json::to_value(r).ok()?.as_str().map(str::to_owned))
        .map(|r| words["highlightReasons"][&r].as_str().map_or(r, str::to_owned))
        .collect();
    backsight_ai::Candidate { start_ms: m.start_ms, end_ms: m.end_ms, score: m.score, reasons }
}

/// The words said in one file, as far as they were read (`read_ms`; missing: all, written by an
/// older Backsight once they were all read).
#[derive(Serialize, Deserialize)]
struct Words {
    source: PathBuf,
    size: u64,
    modified_ms: u64,
    said: Vec<backsight_ai::Said>,
    #[serde(default = "all_read")]
    read_ms: u64,
    /// The language they were read in (missing: `auto`, all older files); another one reads again.
    #[serde(default = "auto")]
    language: String,
    /// The model file that read them (missing: the standard one). Any model's words are kept:
    /// highlights listen with the standard one, the fastest.
    #[serde(default = "standard")]
    model: String,
}

fn auto() -> String {
    "auto".into()
}

fn standard() -> String {
    backsight_captions::model::WHISPER.name.into()
}

fn all_read() -> u64 {
    u64::MAX
}

/// The words said in `found`'s video, written down after each step (`<key>.words.json`) so asking
/// later, or a search stopped by a recording starting, doesn't read them again: the microphone's
/// own track when the file has one (the mix can carry friends' voices from voice chat), else the
/// mix. Read in 5-minute steps, so the memory stays small; before each, [`Step::Between`] lets a
/// clip saved meanwhile have its captions first. `(offset, total_ms)`: where this part starts in
/// the whole video and its length, for `board`. A step that gets nowhere for minutes is listened
/// to once more, then given up.
/// `game`: the game named to the caption model when the file's name doesn't say (a video on the
/// Learn page); empty for none.
fn said_in(
    found: &Found,
    audio_tracks: usize,
    language: &str,
    game: &[String],
    (offset, total_ms): (u64, u64),
    board: &Board,
    say: &dyn Fn(Step),
) -> Result<Vec<backsight_ai::Said>, &'static str> {
    let file = store(&found.source, "words.json");
    let mut w = file
        .as_ref()
        .and_then(|f| fs::read(f).ok())
        .and_then(|b| serde_json::from_slice::<Words>(&b).ok())
        .filter(|w| {
            (w.size, w.modified_ms) == (found.size, found.modified_ms)
                && key(&w.source) == key(&found.source)
                && w.language == language
        })
        .unwrap_or(Words {
            source: found.source.clone(),
            size: found.size,
            modified_ms: found.modified_ms,
            said: Vec::new(),
            read_ms: 0,
            language: language.to_owned(),
            model: standard(),
        });
    if w.read_ms >= found.duration_ms {
        return Ok(w.said);
    }
    let models = backsight_captions::model::dir().map_err(|_| NO_CAPTIONS)?;
    if !backsight_captions::cpu_supported() || !backsight_captions::model::installed(&models) {
        return Err(NO_CAPTIONS);
    }
    let track = crate::shorts::speech_track(audio_tracks);
    let logical = std::thread::available_parallelism().map_or(1, |n| n.get());
    // Someone pressed Find highlights and waits: more threads (the process runs below normal
    // priority, so a game still comes first). After a recording, as few as captions use.
    let threads = if std::env::var_os(WAITED_FOR).is_some() {
        backsight_captions::threads_waited_for(logical)
    } else {
        backsight_captions::threads_for(logical)
    };
    let speed_key = live::listen_key(&standard(), threads);
    let mut speeds = live::Speeds::load();
    let mut tried = false;
    while w.read_ms < found.duration_ms {
        say(Step::Between);
        let end = (w.read_ms + WORDS_PIECE_MS).min(found.duration_ms);
        let remembered = speeds.listen.get(&speed_key).copied().unwrap_or(0.0);
        board.listen_piece(total_ms, offset + w.read_ms, end - w.read_ms, remembered);
        let started = Instant::now();
        let range = (w.read_ms, end);
        let watch = Some(&board.listening);
        let words = match backsight_captions::words_watched(
            &found.source,
            track,
            range,
            &models,
            language,
            false,
            threads,
            watch,
            // No names from the bank: these words feed it, and told names would only confirm
            // themselves. Only the game the user chose, when the file's name doesn't say it.
            game,
        ) {
            Ok(words) => words,
            Err(_) if board.listening_stopped() && !tried => {
                tried = true;
                say(Step::Log(&format!("highlights: listening at {} got nowhere: once more", live::clock(w.read_ms))));
                continue;
            }
            Err(e) if board.listening_stopped() => {
                tracing::warn!("highlights: words of {} got nowhere twice: {e}", found.source.display());
                return Err(LISTENING_STUCK);
            }
            Err(e) => {
                tracing::warn!("highlights: words of {} not read: {e}", found.source.display());
                return Err(
                    "Backsight couldn't read what was said in this video, so the AI helper wasn't asked. These are Backsight's own picks.",
                );
            }
        };
        tried = false;
        let (secs, minutes) = (started.elapsed().as_secs_f64(), (end - w.read_ms) as f64 / 60_000.0);
        say(Step::Log(&format!(
            "highlights: listened to {minutes:.1} min with {speed_key} in {secs:.1} s, {:.1} s per minute",
            secs / minutes
        )));
        // A short last piece is mostly loading the model: it would skew the next time left.
        // shortcut: the time includes waits for other jobs, rare; leave paused time out if seen.
        if minutes >= 1.0 {
            speeds.listen.insert(speed_key.clone(), live::blend(remembered, secs / minutes));
            speeds.save();
        }
        w.said.extend(words.into_iter().filter(|s| !s.text.trim().is_empty()).map(|s| backsight_ai::Said {
            start_ms: s.start_ms,
            end_ms: s.end_ms,
            text: s.text.trim().to_owned(),
        }));
        w.read_ms = end;
        // Words read by a better model before keep that name only while none are added.
        w.model = standard();
        if let Some(file) = &file
            && let Err(e) = serde_json::to_vec(&w).map_err(io::Error::other).and_then(|b| write_atomic(file, &b))
        {
            tracing::warn!("couldn't keep the words of {}: {e}", found.source.display());
        }
    }
    Ok(w.said)
}

/// Below this share of a model on the graphics card, the search says a smaller model is faster.
const SPILL_PERCENT: u8 = 90;

/// The note for `model` with `share` % on the graphics card.
fn spill_note(model: &str, share: u8) -> String {
    format!(
        "Only {share} % of {model} fits in your graphics card's memory, so the rest ran on the processor, several times slower. A smaller model fits better and answers faster."
    )
}

const LISTENING_STUCK: &str = "Listening to what was said got nowhere for minutes, twice, so the AI helper wasn't asked. These are Backsight's own picks.";

/// The search process for the `parts` of one recording: no window, below-normal priority from the
/// start, its progress and answer on stdout ([`progress`], [`asks_next`], [`answer`] read them),
/// and a line on its stdin to go on after each [`NEXT`].
pub fn command(exe: &Path, parts: &[PathBuf], length_ms: u64, helping: Helping, waited_for: bool) -> Command {
    const BELOW_NORMAL_PRIORITY_CLASS: u32 = 0x4000;
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    let mut c = Command::new(exe);
    c.arg(CHILD_FLAG)
        .arg((length_ms / 1000).to_string())
        .arg(helping.arg())
        .args(parts)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .creation_flags(BELOW_NORMAL_PRIORITY_CLASS | CREATE_NO_WINDOW);
    if waited_for {
        c.env(WAITED_FOR, "1");
    }
    c
}

/// Set for a search someone pressed Find highlights or Ask for (not one after a recording).
const WAITED_FOR: &str = "BACKSIGHT_WAITED_FOR";

/// Starts the search process for `parts`, ended with Backsight even if Backsight crashes.
pub fn spawn(
    exe: &Path,
    parts: &[PathBuf],
    length_ms: u64,
    helping: Helping,
    waited_for: bool,
) -> io::Result<std::process::Child> {
    let child = command(exe, parts, length_ms, helping, waited_for).spawn()?;
    crate::job::kill_on_exit(&child);
    Ok(child)
}

/// The length (ms), helping and parts from the arguments after [`CHILD_FLAG`].
fn parse(args: &[String]) -> Option<(u64, Helping, Vec<PathBuf>)> {
    let [seconds, mode, parts @ ..] = args else { return None };
    let helping = match mode.as_str() {
        "no" => Helping::No,
        "words" => Helping::Words,
        "any" => Helping::Any,
        _ => return None,
    };
    let seconds: u64 = seconds.parse().ok()?;
    (!parts.is_empty()).then(|| (seconds * 1000, helping, parts.iter().map(PathBuf::from).collect()))
}

/// `backsight.exe --find-highlights <seconds> <no|words|any> <part>...`: searches in background
/// mode, printing its progress, and prints the answer line. Returns the exit code.
pub fn child_process() -> i32 {
    let _background = system::background_mode();
    let _ = crate::logging::init_job("highlights");
    // After the log is set up, so what it says is kept.
    backfill_knowledge();
    let args: Vec<String> = std::env::args().skip(2).collect();
    let board = std::sync::Arc::new(Board::new(vec![Stage::Sound]));
    print_board(board.clone());
    let say = |step: Step| match step {
        Step::Own(founds) => {
            if let Ok(j) = serde_json::to_string(founds) {
                println!("{OWN}{j}");
            }
        }
        // Waits for the app's line; with stdin closed (started by hand) it returns at once.
        Step::Between => {
            board.pause(true);
            println!("{NEXT}");
            let _ = io::stdin().read_line(&mut String::new());
            board.pause(false);
        }
        Step::Log(line) => {
            tracing::info!("{line}");
            println!("{LOG}{line}");
        }
    };
    let line = match parse(&args) {
        Some((length_ms, helping, parts)) => match search(&parts, length_ms, helping, &board, &say) {
            Ok(founds) => {
                serde_json::to_string(&founds).map(|j| format!("{FOUND}{j}")).unwrap_or_else(|e| format!("{FAILED}{e}"))
            }
            Err(e) => format!("{FAILED}{e}"),
        },
        None => format!("{FAILED}usage: {CHILD_FLAG} <seconds> <no|words|any> <file>..."),
    };
    board.finish();
    println!("{line}");
    i32::from(line.starts_with(FAILED))
}

/// Prints what changed on `board` twice a second until it finishes; its watchdog notices a step
/// that gets nowhere.
fn print_board(board: std::sync::Arc<Board>) {
    let printer = board;
    std::thread::spawn(move || {
        let mut shown: (Option<u8>, Option<Live>) = (None, None);
        while !printer.finished() {
            let (percent, live) = printer.render(Instant::now());
            if shown.0 != Some(percent) {
                println!("{PROGRESS}{percent}");
            }
            if shown.1.as_ref() != Some(&live)
                && let Ok(j) = serde_json::to_string(&live)
            {
                println!("{LIVE}{j}");
            }
            shown = (Some(percent), Some(live));
            std::thread::sleep(Duration::from_millis(500));
        }
    });
}

/// The start mode that learns from one video on the Learn page (ADR 0024).
pub const LEARN_FLAG: &str = "--learn-video";

/// What a learning process that couldn't learn says when captions aren't there.
pub const LEARN_NO_CAPTIONS: &str =
    "Learning listens to what is said: press Download captions on the Audio & captions page first.";

/// `backsight.exe --learn-video <file> [stages done]`: learns the stages not done yet in background
/// mode, its words (names and the game's voice lines) and then, for a short video, its style,
/// printing its progress like a search, `STAGE <bit>` as each is done, then `FOUND` or
/// `FAILED <why>`. Words already read (this or an earlier, stopped run) aren't read again.
pub fn learn_process() -> i32 {
    let _background = system::background_mode();
    let _ = crate::logging::init_job("learn");
    let done: u32 = std::env::args().nth(3).and_then(|d| d.parse().ok()).unwrap_or(0);
    let mut stages = vec![Stage::Listen];
    if done & kb_stage::STYLE == 0 {
        stages.push(Stage::Style);
    }
    let board = std::sync::Arc::new(Board::new(stages));
    print_board(board.clone());
    let say = |step: Step| {
        if let Step::Log(line) = step {
            tracing::info!("{line}");
            println!("{LOG}{line}");
        }
    };
    let line = match std::env::args().nth(2) {
        Some(path) => match learn_from(Path::new(&path), done, &board, &say) {
            Ok(()) => FOUND.to_owned(),
            Err(e) => format!("{FAILED}{e}"),
        },
        None => format!("{FAILED}usage: {LEARN_FLAG} <file>"),
    };
    board.finish();
    println!("{line}");
    i32::from(line.starts_with(FAILED))
}

/// Learns the stages of `path` not in `done`: what is said (kept as the search keeps it, so it is
/// read once), then the style of a short video.
fn learn_from(path: &Path, done: u32, board: &Board, say: &dyn Fn(Step)) -> Result<(), String> {
    let name = path.file_name().unwrap_or_default().to_string_lossy().into_owned();
    let (size, modified_ms) = stamp(path).ok_or_else(|| format!("Backsight can't find \"{name}\" any more."))?;
    let info = media::probe(path).map_err(|e| unreadable(path, e))?;
    let duration_ms = info.duration_ms.ok_or_else(|| unreadable(path, "no length".into()))?;
    if info.audio_tracks == 0 {
        return Err(format!("\"{name}\" has no sound, so there is nothing to hear in it."));
    }
    let found = Found {
        version: VERSION,
        source: path.to_owned(),
        size,
        modified_ms,
        duration_ms,
        length_ms: 0,
        moments: Vec::new(),
        helper: None,
        used: Vec::new(),
    };
    // Learned before the style stage existed, too long for a style: nothing to hear again.
    if done & kb_stage::WORDS != 0 && duration_ms > backsight_knowledge::learn::style::MOST_MS {
        println!("{STAGE}{}", kb_stage::STYLE);
        return Ok(());
    }
    let settings = backsight_config::Settings::load().unwrap_or_default();
    let tracks = info.audio_tracks as usize;
    // The game chosen on the Learn page helps it spell the game's own words.
    let game: Vec<String> = Some(crate::knowledge::game(path)).filter(|g| !g.trim().is_empty()).into_iter().collect();
    let said = said_in(&found, tracks, &settings.audio.captions_language, &game, (0, duration_ms), board, say)
        .map_err(|e| match e {
            NO_CAPTIONS => LEARN_NO_CAPTIONS.to_owned(),
            LISTENING_STUCK => "Listening got nowhere for minutes, twice. Try again.".to_owned(),
            _ => "Backsight couldn't hear what was said in this video. Try again.".to_owned(),
        })?;
    // Not kept (the bank busy or gone): the stage isn't done, so it is learned again.
    const NOT_KEPT: &str = "Backsight couldn't keep what it learned from this video. Try again.";
    if done & kb_stage::WORDS == 0 {
        let game_sound = crate::shorts::speech_track(tracks).is_some();
        if !crate::knowledge::learn_words(path, &crate::knowledge::segments(&said), game_sound) {
            return Err(NOT_KEPT.to_owned());
        }
        println!("{STAGE}{}", kb_stage::WORDS);
    }
    if done & kb_stage::STYLE == 0 {
        board.stage(Stage::Style);
        if duration_ms <= backsight_knowledge::learn::style::MOST_MS {
            let measures = style_of(path, tracks, duration_ms, &said)?;
            say(Step::Log(&format!("learn: the style of {name}: {measures:?}")));
            if !crate::knowledge::learn_style(path, &measures) {
                return Err(NOT_KEPT.to_owned());
            }
        }
        println!("{STAGE}{}", kb_stage::STYLE);
    }
    Ok(())
}

/// The style measures of the short video `path` (`tracks` sound tracks, `duration_ms` long, with
/// `said` heard in it), as `backsight_knowledge::learn::style` names them.
fn style_of(
    path: &Path,
    tracks: usize,
    duration_ms: u64,
    said: &[backsight_ai::Said],
) -> Result<Vec<(&'static str, f64)>, String> {
    let mut sound = Vec::new();
    for (i, source) in sources(tracks).into_iter().enumerate() {
        sound.push(Track { source, levels: media::audio_levels(path, i).map_err(|e| unreadable(path, e))? });
    }
    let never = std::sync::atomic::AtomicBool::new(false);
    let cuts = backsight_encode::short::shot_changes(path, &never).map_err(|e| unreadable(path, e))?;
    Ok(style_measures(backsight_highlights::action_onset_ms(&sound), cuts.len(), duration_ms, said))
}

/// [`style_of`] once measured: the loud part's start, the number of shot changes, the length and
/// the words heard.
fn style_measures(
    lead_ms: Option<u64>,
    cuts: usize,
    duration_ms: u64,
    said: &[backsight_ai::Said],
) -> Vec<(&'static str, f64)> {
    use backsight_knowledge::learn::style;
    let mut out = vec![(style::LENGTH, duration_ms as f64), (style::SHOT, duration_ms as f64 / (cuts + 1) as f64)];
    if let Some(lead) = lead_ms.filter(|&l| l <= style::LEAD_MOST_MS) {
        out.push((style::LEAD, lead as f64));
    }
    let words: usize = said.iter().map(|s| s.text.split_whitespace().count()).sum();
    if words > 0 && duration_ms >= 10_000 {
        out.push((style::WPM, (words as f64 * 60_000.0 / duration_ms as f64).round()));
    }
    out
}

/// The learning stage a learning process's line says is done, if it is one.
pub fn stage_done(line: &str) -> Option<u32> {
    line.strip_prefix(STAGE)?.trim().parse().ok()
}

/// Starts the learning process for `path`, hidden, below normal priority and ended with Backsight.
pub fn learn_spawn(exe: &Path, path: &Path, done: u32) -> io::Result<std::process::Child> {
    const BELOW_NORMAL_PRIORITY_CLASS: u32 = 0x4000;
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    let child = Command::new(exe)
        .arg(LEARN_FLAG)
        .arg(path)
        .arg(done.to_string())
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .creation_flags(BELOW_NORMAL_PRIORITY_CLASS | CREATE_NO_WINDOW)
        .spawn()?;
    crate::job::kill_on_exit(&child);
    Ok(child)
}

/// Whether the captions model is there to learn what is said.
pub fn can_listen() -> bool {
    backsight_captions::cpu_supported()
        && backsight_captions::model::dir().is_ok_and(|d| backsight_captions::model::installed(&d))
}

/// Whether a learning process's line is its answer: `Ok` learned, `Err` why not.
pub fn learned(line: &str) -> Option<Result<(), String>> {
    if line.trim_end() == FOUND.trim_end() {
        return Some(Ok(()));
    }
    line.strip_prefix(FAILED).map(|e| Err(e.to_owned()))
}

/// Forgets the words read from `path`, so Start over reads them again.
pub fn forget_words(path: &Path) {
    if let Some(file) = store(path, "words.json")
        && let Err(e) = fs::remove_file(&file)
        && e.kind() != io::ErrorKind::NotFound
    {
        tracing::warn!("couldn't forget the words of {}: {e}", path.display());
    }
}

/// The progress (0-100) a search process line gives, if it is one.
pub fn progress(line: &str) -> Option<u8> {
    line.strip_prefix(PROGRESS)?.trim().parse::<u8>().ok().map(|p| p.min(100))
}

/// What the search is doing, if the line says.
pub fn live(line: &str) -> Option<Live> {
    serde_json::from_str(line.strip_prefix(LIVE)?).ok()
}

/// A line the search process asks to put in Backsight's log, if it is one.
pub fn log_line(line: &str) -> Option<&str> {
    line.strip_prefix(LOG)
}

/// Whether a search process line asks to go on (answer with a line on its stdin).
pub fn asks_next(line: &str) -> bool {
    line.trim_end() == NEXT
}

/// The search process's answer from its stdout: one result per part. `None` when it printed none
/// (it was killed or crashed).
pub fn answer(stdout: &str) -> Option<Result<Vec<Found>, String>> {
    let line = stdout.lines().rev().find(|l| l.starts_with(FOUND) || l.starts_with(FAILED));
    // Stopped while the helper was asked: Backsight's own picks.
    let Some(line) = line else {
        let own = stdout.lines().rev().find_map(|l| l.strip_prefix(OWN))?;
        return serde_json::from_str(own).ok().map(Ok);
    };
    Some(match line.strip_prefix(FOUND) {
        Some(json) => serde_json::from_str(json).map_err(|e| {
            tracing::warn!("highlights: damaged answer: {e}");
            "Finding highlights went wrong. Try again.".to_owned()
        }),
        None => Err(line[FAILED.len()..].to_owned()),
    })
}

/// What an earlier search found in `path` or its other format (a recording's MKV and its MP4
/// copy share one result), if that file hasn't changed since and the same length was asked for.
pub fn kept(path: &Path, length_ms: u64) -> Option<Found> {
    let found: Found = serde_json::from_slice(&fs::read(store(path, "json")?).ok()?).ok()?;
    let fresh = found.version == VERSION
        && found.length_ms == length_ms
        && key(&found.source) == key(path)
        && stamp(&found.source) == Some((found.size, found.modified_ms));
    fresh.then_some(found)
}

/// Keeps `found` for [`kept`].
pub fn keep(found: &Found) {
    if let Some(file) = store(&found.source, "json")
        && let Err(e) = serde_json::to_vec(found).map_err(io::Error::other).and_then(|b| write_atomic(&file, &b))
    {
        tracing::warn!("couldn't keep the highlights of {}: {e}", found.source.display());
    }
}

/// Notes the moments (ms from the start) clips were saved while `recording` was made, for its
/// search. Kept by name without the extension, so the MP4 made from an MKV recording finds them.
pub fn note_saves(recording: &Path, saves_ms: &[u64]) {
    if saves_ms.is_empty() {
        return;
    }
    if let Some(file) = store(recording, "saves.json")
        && let Err(e) = serde_json::to_vec(saves_ms).map_err(io::Error::other).and_then(|b| write_atomic(&file, &b))
    {
        tracing::warn!("couldn't note the clips saved during {}: {e}", recording.display());
    }
}

/// Notes what [`search`] needs of a recording just finished as the files `parts` (one, or the
/// parts it was split into, in order): the moments clips were saved (ms in the whole recording,
/// noted in the part that holds each) and, for split parts, which files belong together.
pub fn note_recording(parts: &[PathBuf], saves_ms: &[u64]) {
    let [first, ..] = parts else { return };
    if parts.len() == 1 {
        return note_saves(first, saves_ms);
    }
    let length = |p: &PathBuf| match media::probe(p).map(|i| i.duration_ms) {
        Ok(Some(ms)) => ms,
        // Later saves are noted in this part then; its search drops those past its end.
        other => {
            tracing::warn!("highlights: no length of {}: {other:?}", p.display());
            u64::MAX
        }
    };
    if !saves_ms.is_empty() {
        let durations: Vec<u64> = parts.iter().map(length).collect();
        for (part, saves) in parts.iter().zip(split_saves(&durations, saves_ms)) {
            note_saves(part, &saves);
        }
    }
    for part in parts {
        let set = serde_json::json!({ "source": part, "parts": parts });
        if let Some(file) = store(part, "parts.json")
            && let Err(e) = serde_json::to_vec(&set).map_err(io::Error::other).and_then(|b| write_atomic(&file, &b))
        {
            tracing::warn!("couldn't note the parts of {}: {e}", part.display());
        }
    }
}

/// `saves_ms` (in the whole recording) per part `durations_ms` long, in each part's own time.
fn split_saves(durations_ms: &[u64], saves_ms: &[u64]) -> Vec<Vec<u64>> {
    let mut out = vec![Vec::new(); durations_ms.len()];
    for &at in saves_ms {
        let mut offset = 0u64;
        for (i, &d) in durations_ms.iter().enumerate() {
            if at < offset.saturating_add(d) || i + 1 == durations_ms.len() {
                out[i].push(at - offset);
                break;
            }
            offset = offset.saturating_add(d);
        }
    }
    out
}

/// The files of the recording `path` belongs to, in order: `path` itself among the other parts it
/// was split into (each part's MP4 copy when there is one), or just `path`.
pub fn parts_of(path: &Path) -> Vec<PathBuf> {
    let listed: Option<Vec<PathBuf>> = store(path, "parts.json")
        .and_then(|f| fs::read(f).ok())
        .and_then(|b| serde_json::from_slice::<serde_json::Value>(&b).ok())
        .and_then(|v| serde_json::from_value(v.get("parts")?.clone()).ok());
    let Some(listed) = listed.filter(|l| l.len() > 1 && l.iter().any(|p| same_video(p, path))) else {
        return vec![path.to_path_buf()];
    };
    let here = |p: PathBuf| {
        let mp4 = p.with_extension("mp4");
        if mp4.is_file() { Some(mp4) } else { p.is_file().then_some(p) }
    };
    listed.into_iter().filter_map(|p| if same_video(&p, path) { Some(path.to_path_buf()) } else { here(p) }).collect()
}

/// `%APPDATA%\Backsight\highlights-todo.json`: recordings to find highlights in by themselves,
/// kept until found so quitting doesn't lose them (decision 4). Tests share one file of their own.
fn todo_path() -> Option<PathBuf> {
    if cfg!(test) {
        return Some(std::env::temp_dir().join(format!("backsight-highlights-todo-{}.json", std::process::id())));
    }
    backsight_config::app_dir().ok().map(|d| d.join("highlights-todo.json"))
}

/// Adds the recording `path` (its first part) to the to-do list. A damaged list is set aside, never
/// overwritten.
pub fn todo_add(path: &Path) {
    crate::vertical::edit_at(todo_path(), |list: &mut Vec<PathBuf>| {
        if !list.iter().any(|p| same_video(p, path)) {
            list.push(path.to_path_buf());
        }
    });
}

/// Takes the recording `path` (or its other format) off the to-do list.
pub fn todo_done(path: &Path) {
    crate::vertical::edit_at(todo_path(), |list: &mut Vec<PathBuf>| list.retain(|p| !same_video(p, path)));
}

/// The recordings still to find highlights in, oldest first.
pub fn todo() -> Vec<PathBuf> {
    crate::vertical::edit_at(todo_path(), |list: &mut Vec<PathBuf>| list.clone())
}

/// Keeps the highlights sheet's edits for `path` (titles, edges, which to keep), so they are there
/// after a restart; `manual` for the sheet of Make a short, kept apart. Saved beside its
/// highlights, with the video's path so tidying finds it.
pub fn keep_sheet(path: &Path, manual: bool, sheet: &serde_json::Value) {
    let kept = serde_json::json!({ "source": path, "sheet": sheet });
    if let Some(file) = store(path, sheet_ext(manual))
        && let Err(e) = serde_json::to_vec(&kept).map_err(io::Error::other).and_then(|b| write_atomic(&file, &b))
    {
        tracing::warn!("couldn't keep the highlights sheet of {}: {e}", path.display());
    }
}

/// The sheet's key from the window: the video, and `|manual` for Make a short's own sheet.
pub fn sheet_key(key: &str) -> (PathBuf, bool) {
    match key.strip_suffix("|manual") {
        Some(path) => (PathBuf::from(path), true),
        None => (PathBuf::from(key), false),
    }
}

fn sheet_ext(manual: bool) -> &'static str {
    if manual { "manual.sheet.json" } else { "sheet.json" }
}

/// The sheet's edits kept for `path`, if any.
pub fn sheet_of(path: &Path, manual: bool) -> Option<serde_json::Value> {
    let kept: serde_json::Value = serde_json::from_slice(&fs::read(store(path, sheet_ext(manual))?).ok()?).ok()?;
    kept.get("sheet").cloned()
}

fn saves_of(path: &Path) -> Vec<u64> {
    store(path, "saves.json")
        .and_then(|f| fs::read(f).ok())
        .and_then(|b| serde_json::from_slice(&b).ok())
        .unwrap_or_default()
}

/// The size and modified time (ms) of `path`.
fn stamp(path: &Path) -> Option<(u64, u64)> {
    let meta = fs::metadata(path).ok()?;
    let modified = meta.modified().ok()?.duration_since(UNIX_EPOCH).ok()?.as_millis() as u64;
    Some((meta.len(), modified))
}

/// `%APPDATA%\Backsight\highlights\<key>.<ext>` for `path`: the key names the file without its
/// extension, case-insensitively (Windows paths), so a recording and its MP4 copy share it.
fn store(path: &Path, ext: &str) -> Option<PathBuf> {
    let dir = if cfg!(test) {
        // Windows reuses process ids: a run's own folder, so an earlier run's leftovers can't leak in.
        static RUN: std::sync::OnceLock<u128> = std::sync::OnceLock::new();
        let run = RUN.get_or_init(|| {
            std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_nanos())
        });
        std::env::temp_dir().join(format!("backsight-highlights-{}-{run}", std::process::id()))
    } else {
        backsight_config::app_dir().ok()?.join("highlights")
    };
    fs::create_dir_all(&dir).ok()?;
    Some(dir.join(format!("{:016x}.{ext}", key(path))))
}

/// Whether `a` and `b` share kept results and sheets (a recording and its MP4 copy).
pub fn same_video(a: &Path, b: &Path) -> bool {
    key(a) == key(b)
}

/// FNV-1a of the lowercase path without its extension: stable across runs and versions.
fn key(path: &Path) -> u64 {
    // `C:/a/b` and `C:\a\b` are one file on Windows; the window and the Library may spell it either way.
    let stem = path.with_extension("").to_string_lossy().to_lowercase().replace('/', "\\");
    stem.bytes().fold(0xcbf2_9ce4_8422_2325, |h, b| (h ^ u64::from(b)).wrapping_mul(0x100_0000_01b3))
}

/// Writes `bytes` to `path` through a flushed `.part` file and a rename, so a power cut never leaves
/// half a file.
pub(crate) fn write_atomic(path: &Path, bytes: &[u8]) -> io::Result<()> {
    let part = path.with_extension("part");
    let mut file = fs::File::create(&part)?;
    io::Write::write_all(&mut file, bytes)?;
    file.sync_all()?;
    drop(file);
    fs::rename(&part, path)
}

/// Removes kept results whose file is gone, and the oldest beyond 200. Call at start.
pub fn tidy() {
    let Some(dir) = store(Path::new("x"), "json").and_then(|f| f.parent().map(Path::to_path_buf)) else { return };
    let Ok(entries) = fs::read_dir(&dir) else { return };
    let mut results: Vec<(std::time::SystemTime, PathBuf)> = Vec::new();
    for e in entries.flatten() {
        let p = e.path();
        // A write cut off by a power loss (not one being written now).
        if p.extension().is_some_and(|x| x == "part") {
            let old = e.metadata().and_then(|m| m.modified()).ok().and_then(|m| m.elapsed().ok());
            if old.is_some_and(|age| age.as_secs() > 60) {
                let _ = fs::remove_file(&p);
            }
            continue;
        }
        let name = p.to_string_lossy();
        if [".sheet.json", ".words.json", ".parts.json"].iter().any(|x| name.ends_with(x)) {
            let gone = fs::read(&p)
                .ok()
                .and_then(|b| serde_json::from_slice::<serde_json::Value>(&b).ok())
                .and_then(|v| v.get("source").and_then(|s| s.as_str()).map(PathBuf::from))
                .is_none_or(|source| gone(&source));
            if gone {
                let _ = fs::remove_file(&p);
            }
            continue;
        }
        if p.extension().is_some_and(|x| x == "json") && !p.to_string_lossy().ends_with(".saves.json") {
            let gone = fs::read(&p)
                .ok()
                .and_then(|b| serde_json::from_slice::<Found>(&b).ok())
                .is_none_or(|f| gone(&f.source));
            if gone {
                let _ = fs::remove_file(&p);
                let _ = fs::remove_file(saves(&p));
            } else if let Ok(m) = e.metadata().and_then(|m| m.modified()) {
                results.push((m, p));
            }
        }
    }
    results.sort();
    let extra = results.len().saturating_sub(200);
    // Only the result, which a new search makes again; the clips saved during the video can't be.
    // shortcut: a saves file whose result was evicted stays after its video is gone (bytes each);
    // tidy those by their own source if the folder ever grows.
    results.into_iter().take(extra).for_each(|(_, p)| {
        let _ = fs::remove_file(&p);
    });
}

/// Once, the first time the knowledge bank is used: the words and sheets kept before it existed
/// (`<key>.words.json`, `<key>.sheet.json`, `<key>.manual.sheet.json`) are learned from. Read
/// only: never changed.
pub fn backfill_knowledge() {
    if crate::knowledge::bank().is_none_or(|b| b.meta("backfilled").is_some()) {
        return;
    }
    let Some(dir) = store(Path::new("x"), "json").and_then(|f| f.parent().map(Path::to_path_buf)) else { return };
    let (mut words, mut sheets) = (Vec::new(), Vec::new());
    for p in fs::read_dir(&dir).into_iter().flatten().flatten().map(|e| e.path()) {
        let name = p.to_string_lossy().into_owned();
        let Some(bytes) = fs::read(&p).ok() else { continue };
        if name.ends_with(".words.json") {
            if let Ok(w) = serde_json::from_slice::<Words>(&bytes) {
                words.push((w.source, w.said));
            }
        } else if name.ends_with(".sheet.json")
            && let Ok(v) = serde_json::from_slice::<serde_json::Value>(&bytes)
            && let Some(source) = v["source"].as_str()
        {
            sheets.push((PathBuf::from(source), name.ends_with(".manual.sheet.json"), v["sheet"].clone()));
        }
    }
    crate::knowledge::backfill(&words, &sheets);
}

/// The clips saved during the video whose kept file (`<key>.<ext>`) is `kept`: `<key>.saves.json`.
fn saves(kept: &Path) -> PathBuf {
    let name = kept.file_name().unwrap_or_default().to_string_lossy();
    kept.with_file_name(format!("{}.saves.json", name.split('.').next().unwrap_or_default()))
}

/// `source` and every copy of it were deleted: its folder is there without them. A folder that
/// can't be seen (a drive not plugged in, a share offline) keeps its results.
// shortcut: a deleted folder keeps its sheets and words too (results stay capped at 200); remove
// them after some months unseen if the store grows large.
fn gone(source: &Path) -> bool {
    source.parent().is_some_and(Path::is_dir) && !any_copy(source)
}

/// Whether `source`, or another file sharing its results (its MKV or MP4 copy), is there.
fn any_copy(source: &Path) -> bool {
    if source.exists() {
        return true;
    }
    let Some(dir) = source.parent() else { return false };
    fs::read_dir(dir).is_ok_and(|mut files| files.any(|f| f.is_ok_and(|f| same_video(&f.path(), source))))
}

#[cfg(test)]
mod tests {

    #[test]
    fn a_learning_process_answer_is_read() {
        assert_eq!(learned(&format!("{FOUND}\r")), Some(Ok(())));
        assert_eq!(learned(&format!("{FAILED}{LEARN_NO_CAPTIONS}")), Some(Err(LEARN_NO_CAPTIONS.to_owned())));
        assert_eq!(learned(&format!("{FOUND}[]")), None, "a search's answer isn't one");
        assert_eq!(learned("PROGRESS 40"), None);
        assert_eq!(stage_done(&format!("{STAGE}2\r")), Some(2));
        assert_eq!(stage_done("PROGRESS 2"), None);
    }

    #[test]
    fn a_short_videos_style_is_measured_in_plain_numbers() {
        use backsight_knowledge::learn::style;
        let said = |text: &str| backsight_ai::Said { start_ms: 0, end_ms: 1, text: text.into() };
        let m = style_measures(Some(2_500), 9, 30_000, &[said("one two three"), said("four five")]);
        let get = |k| m.iter().find(|(n, _)| *n == k).map(|(_, v)| *v);
        assert_eq!(get(style::LENGTH), Some(30_000.0));
        assert_eq!(get(style::SHOT), Some(3_000.0), "ten shots in 30 s");
        assert_eq!(get(style::LEAD), Some(2_500.0));
        assert_eq!(get(style::WPM), Some(10.0), "5 words in half a minute");
        let quiet = style_measures(None, 0, 8_000, &[said("hi")]);
        assert!(quiet.iter().all(|(n, _)| *n != style::LEAD && *n != style::WPM), "{quiet:?}");
        let late = style_measures(Some(47_000), 0, 58_000, &[]);
        assert!(late.iter().all(|(n, _)| *n != style::LEAD), "first loud at its end: no lead-in");
    }

    #[test]
    fn forward_and_back_slashes_are_one_key() {
        assert_eq!(key(Path::new("C:/Videos/Clip.mp4")), key(Path::new(r"C:\Videos\clip.mp4")));
    }

    use super::*;
    use backsight_highlights::Reason;

    /// Tests that write to or tidy the shared test store take turns.
    static STORE: std::sync::Mutex<()> = std::sync::Mutex::new(());

    #[test]
    fn a_video_on_a_drive_not_plugged_in_is_not_gone() {
        let dir = tempfile::tempdir().unwrap();
        assert!(gone(&dir.path().join("deleted.mp4")), "its folder is there without it");
        assert!(!gone(Path::new(r"Q:\Unplugged\Game 2026-11-20 20.00.00.mkv")), "no such drive here");
        assert!(!gone(&dir.path().join("no folder").join("x.mp4")), "a folder that can't be seen");
    }

    #[test]
    fn a_recording_and_its_mp4_copy_share_a_key() {
        assert_eq!(key(Path::new(r"C:\Videos\Game 1.mkv")), key(Path::new(r"c:\videos\game 1.MP4")));
        assert_ne!(key(Path::new(r"C:\Videos\Game 1.mkv")), key(Path::new(r"C:\Videos\Game 2.mkv")));
    }

    #[test]
    fn the_answer_line_is_read_back_and_a_missing_one_is_none() {
        let found = Found {
            version: VERSION,
            source: "C:\\a.mp4".into(),
            size: 1,
            modified_ms: 2,
            duration_ms: 60_000,
            length_ms: 30_000,
            moments: vec![Moment { start_ms: 0, end_ms: 30_000, score: 100, reasons: vec![Reason::Marker] }],
            helper: None,
            used: Vec::new(),
        };
        let found = vec![found];
        let out = format!("some log\n{PROGRESS}40\n{NEXT}\n{FOUND}{}\n", serde_json::to_string(&found).unwrap());
        assert_eq!(answer(&out), Some(Ok(found.clone())));
        assert_eq!(answer("FAILED Backsight couldn't read it.\n"), Some(Err("Backsight couldn't read it.".into())));
        assert_eq!(answer(""), None, "killed: no line");
        assert!(matches!(answer("FOUND {broken"), Some(Err(_))));
        let own = format!("{OWN}{}\n", serde_json::to_string(&found).unwrap());
        assert_eq!(answer(&own), Some(Ok(found.clone())), "stopped while asking the helper: the own picks");
        let mut helped = found.clone();
        helped[0].moments.clear();
        let both = format!("{own}{FOUND}{}\n", serde_json::to_string(&helped).unwrap());
        assert_eq!(answer(&both), Some(Ok(helped)), "the final answer wins");
        // What the app reads while the search works.
        assert_eq!(
            (progress("PROGRESS 40"), progress("PROGRESS 250"), progress("FOUND [")),
            (Some(40), Some(100), None)
        );
        assert!(asks_next("NEXT?\r") && !asks_next("NEXT? no"));
    }

    #[test]
    fn the_child_takes_its_length_mode_and_parts() {
        let args = |a: &[&str]| a.iter().map(|s| (*s).to_owned()).collect::<Vec<_>>();
        let (ms, helping, parts) = parse(&args(&["60", "words", "a.mkv", "b.mkv"])).unwrap();
        assert_eq!((ms, helping, parts), (60_000, Helping::Words, vec![PathBuf::from("a.mkv"), "b.mkv".into()]));
        assert!(parse(&args(&["60", "no"])).is_none(), "no file");
        assert_eq!(parse(&args(&["30", "no", "a.mkv"])).map(|p| p.1), Some(Helping::No));
        assert_eq!(parse(&args(&["30", "any", "a.mkv"])).map(|p| p.1), Some(Helping::Any));
        assert!(parse(&args(&["60", "maybe", "a.mkv"])).is_none());
        assert!(parse(&args(&["a.mkv", "60"])).is_none(), "the old order");
        let c = command(Path::new("backsight.exe"), &["a.mkv".into(), "b.mkv".into()], 45_000, Helping::No, false);
        let got: Vec<_> = c.get_args().map(|a| a.to_string_lossy().into_owned()).collect();
        assert_eq!(got, [CHILD_FLAG, "45", "no", "a.mkv", "b.mkv"]);
        assert_eq!(c.get_envs().count(), 0, "after a recording: few threads");
        let c = command(Path::new("backsight.exe"), &["a.mkv".into()], 45_000, Helping::No, true);
        assert!(c.get_envs().any(|(k, v)| k == WAITED_FOR && v.is_some()), "pressed: more threads");
    }

    fn sound(levels: &[f32], duration_ms: u64, markers_ms: &[u64], saves_ms: &[u64]) -> Sound {
        let tracks = vec![Track { source: backsight_highlights::Source::Mix, levels: levels.to_vec() }];
        Sound { tracks, markers_ms: markers_ms.to_vec(), saves_ms: saves_ms.to_vec(), duration_ms }
    }

    #[test]
    fn split_parts_are_joined_as_one_video_and_moments_go_back_to_their_part() {
        // A 1.2 s part whose levels run two steps over, then a 1 s part.
        let (tracks, markers, saves, total) = join(&[
            sound(&[-20.0, -21.0, -22.0, -23.0], 1_200, &[100], &[]),
            sound(&[-5.0, -6.0], 1_000, &[0], &[700]),
        ]);
        assert_eq!(tracks[0].levels, [-20.0, -21.0, -5.0, -6.0], "part 2 starts at the step it starts in");
        assert_eq!((markers, saves, total), (vec![100, 1_200], vec![1_900], 2_200));
        let (tracks, ..) = join(&[sound(&[-20.0], 1_500, &[], &[]), sound(&[-5.0], 500, &[], &[])]);
        assert_eq!(tracks[0].levels, [-20.0, SILENT_DB, SILENT_DB, -5.0], "a short part is padded");

        let parts = [600_000, 600_000, 300_000];
        assert_eq!(place(&parts, 30_000, 60_000), (0, 30_000, 60_000));
        assert_eq!(place(&parts, 650_000, 680_000), (1, 50_000, 80_000));
        assert_eq!(place(&parts, 580_000, 610_000), (0, 570_000, 600_000), "mostly in part 1: moved back inside it");
        assert_eq!(place(&parts, 595_000, 625_000), (1, 0, 30_000), "mostly in part 2: moved to its start");
        assert_eq!(place(&parts, 1_190_000, 1_230_000), (2, 0, 40_000));
        assert_eq!(place(&[20_000, 600_000], 10_000, 40_000), (1, 0, 30_000), "the part holding more");
        assert_eq!(place(&[20_000], 0, 30_000), (0, 0, 20_000), "shortened to a short part");
        assert_eq!(place(&parts, 600_000, 600_000), (1, 0, 0), "an empty moment stays where it starts");
    }

    #[test]
    fn clips_saved_during_a_split_recording_are_noted_in_their_part() {
        assert_eq!(
            split_saves(&[1_000, 2_000, 500], &[10, 999, 1_000, 2_999, 3_000, 9_000]),
            [vec![10, 999], vec![0, 1_999], vec![0, 6_000]]
        );
        assert_eq!(
            split_saves(&[u64::MAX, 2_000], &[5_000_000]),
            [vec![5_000_000], vec![]],
            "a part of no known length"
        );
        assert!(split_saves(&[], &[5]).is_empty());
    }

    #[test]
    fn the_parts_of_a_split_recording_are_found_from_any_part() {
        let _turn = STORE.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        let dir = std::env::temp_dir().join(format!("backsight-hl-parts-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        let parts: Vec<PathBuf> =
            ["Game 14.00.00.mkv", "Game 14.30.00.mkv", "Game 15.00.00.mkv"].map(|n| dir.join(n)).into();
        parts.iter().for_each(|p| fs::write(p, b"v").unwrap());
        fs::write(parts[1].with_extension("mp4"), b"copy").unwrap();
        assert_eq!(parts_of(&parts[0]), [parts[0].clone()], "nothing noted: one file");
        note_recording(&parts, &[]);
        let mp4 = parts[1].with_extension("mp4");
        assert_eq!(parts_of(&parts[0]), [parts[0].clone(), mp4.clone(), parts[2].clone()], "the MP4 copy of part 2");
        assert_eq!(
            parts_of(&parts[1]),
            [parts[0].clone(), parts[1].clone(), parts[2].clone()],
            "the asked file itself"
        );
        fs::remove_file(&parts[2]).unwrap();
        assert_eq!(parts_of(&mp4), [parts[0].clone(), mp4.clone()], "a deleted part is left out");
        assert_eq!(parts_of(&dir.join("Other.mkv")), [dir.join("Other.mkv")]);
        tidy();
        assert_eq!(parts_of(&parts[0]).len(), 2, "tidying keeps the set while its files are there");
        let _ = fs::remove_dir_all(&dir);
        tidy();
        assert_eq!(parts_of(&parts[0]), [parts[0].clone()], "and drops it once they are gone");
    }

    #[test]
    fn the_to_do_list_survives_a_restart_and_a_damaged_one_is_set_aside() {
        let file = todo_path().unwrap();
        let _ = fs::remove_file(&file);
        todo_add(Path::new(r"C:\v\Game 1.mkv"));
        todo_add(Path::new(r"C:\v\game 1.mp4"));
        todo_add(Path::new(r"C:\v\Game 2.mkv"));
        assert_eq!(todo(), [PathBuf::from(r"C:\v\Game 1.mkv"), r"C:\v\Game 2.mkv".into()], "one entry per video");
        todo_done(Path::new(r"C:\v\Game 1.mp4"));
        assert_eq!(todo(), [PathBuf::from(r"C:\v\Game 2.mkv")], "found as its MP4 copy");
        fs::write(&file, b"{damaged").unwrap();
        assert!(todo().is_empty());
        let aside = file.with_extension("json.damaged");
        assert_eq!(fs::read(&aside).unwrap(), b"{damaged", "set aside, not overwritten");
        todo_add(Path::new(r"C:\v\Game 3.mkv"));
        assert_eq!(todo(), [PathBuf::from(r"C:\v\Game 3.mkv")]);
        let _ = (fs::remove_file(&file), fs::remove_file(&aside));
    }

    #[test]
    fn results_are_kept_until_the_file_changes() {
        let _turn = STORE.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        let dir = std::env::temp_dir().join(format!("backsight-hl-file-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        let file = dir.join("rec.mp4");
        fs::write(&file, b"one").unwrap();
        let (size, modified_ms) = stamp(&file).unwrap();
        let found = Found {
            version: VERSION,
            source: file.clone(),
            size,
            modified_ms,
            duration_ms: 1,
            length_ms: 30_000,
            moments: vec![],
            helper: None,
            used: Vec::new(),
        };
        keep(&found);
        assert_eq!(kept(&file, 30_000), Some(found));
        assert_eq!(kept(&file, 60_000), None, "another length is searched again");
        fs::write(&file, b"changed").unwrap();
        assert_eq!(kept(&file, 30_000), None, "a changed file is searched again");
        note_saves(&file, &[5_000, 9_000]);
        assert_eq!(saves_of(&dir.join("rec.mkv")), [5_000, 9_000], "shared with the other format");
        let (size, modified_ms) = stamp(&file).unwrap();
        let source = file.clone();
        keep(&Found {
            version: VERSION,
            source,
            size,
            modified_ms,
            duration_ms: 1,
            length_ms: 30_000,
            moments: vec![],
            helper: None,
            used: Vec::new(),
        });
        assert!(kept(&dir.join("rec.mkv"), 30_000).is_some(), "the MKV finds its MP4 copy's result");
        tidy();
        assert_eq!(saves_of(&file), [5_000, 9_000], "kept while the video is there");
        fs::remove_file(&file).unwrap();
        tidy();
        assert!(store(&file, "json").is_some_and(|f| !f.exists()), "the result goes with the video");
        assert_eq!(saves_of(&file), [0; 0], "and so do the clips saved during it");
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn sheet_edits_are_kept_until_the_video_is_gone() {
        let _turn = STORE.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        let dir = std::env::temp_dir().join(format!("backsight-hl-sheet-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        let file = dir.join("long.mp4");
        fs::write(&file, b"v").unwrap();
        assert_eq!(sheet_of(&file, false), None);
        let sheet = serde_json::json!({ "shape": "4:5", "rows": [{ "title": "Big play", "keep": true }] });
        keep_sheet(&file, false, &sheet);
        assert_eq!(sheet_of(&file, false), Some(sheet.clone()));
        assert_eq!(sheet_of(&file, true), None, "Make a short's sheet is kept apart");
        keep_sheet(&file, true, &serde_json::json!({ "shape": "1:1" }));
        tidy();
        assert_eq!(sheet_of(&file, false), Some(sheet), "tidying keeps a sheet whose video is there");
        let copy = dir.join("long.mkv");
        fs::write(&copy, b"v").unwrap();
        fs::remove_file(&file).unwrap();
        tidy();
        assert!(sheet_of(&copy, false).is_some(), "kept while the recording's other copy is there");
        fs::remove_file(&copy).unwrap();
        tidy();
        assert_eq!((sheet_of(&file, false), sheet_of(&file, true)), (None, None), "both go once the video is gone");
        let _ = fs::remove_dir_all(&dir);
    }

    /// A one-answer fake Ollama on this PC: its address, and what it was sent.
    fn fake_ollama(text: &str) -> (String, std::sync::mpsc::Receiver<String>) {
        use std::io::{BufRead, Write};
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let address = format!("http://{}", listener.local_addr().unwrap());
        let body = serde_json::json!({ "message": { "content": text }, "done": true }).to_string();
        let (tx, rx) = std::sync::mpsc::channel();
        // The model list (the reachability check), then the question, each on its own connection.
        // Also the loaded list after answering: 30 % of the model on the graphics card.
        let models = serde_json::json!({ "models": [{ "name": "qwen3:8b", "size": 10, "size_vram": 3 }] }).to_string();
        std::thread::spawn(move || {
            for mut s in listener.incoming().map_while(Result::ok) {
                let mut r = std::io::BufReader::new(s.try_clone().unwrap());
                let (mut length, mut get) = (0, None);
                loop {
                    let mut line = String::new();
                    if r.read_line(&mut line).unwrap_or(0) == 0 || line == "\r\n" {
                        break;
                    }
                    get.get_or_insert(line.starts_with("GET"));
                    if let Some(v) = line.to_ascii_lowercase().strip_prefix("content-length:") {
                        length = v.trim().parse().unwrap_or(0);
                    }
                }
                let reply = if get == Some(true) {
                    &models
                } else {
                    let mut sent = vec![0; length];
                    let _ = std::io::Read::read_exact(&mut r, &mut sent);
                    let _ = tx.send(String::from_utf8_lossy(&sent).into_owned());
                    &body
                };
                let _ =
                    write!(s, "HTTP/1.1 200 OK\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{reply}", reply.len());
            }
        });
        (address, rx)
    }

    #[test]
    fn the_test_button_loads_asks_and_keeps_where_the_model_ran() {
        let _turn = STORE.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        let picks = r#"{"picks":[{"start_s":40,"end_s":70,"score":91,"title":"1v3 clutch","description":"Alone on B.","why":"You calmly clutch a 1v3"}]}"#;
        let (address, sent) = fake_ollama(picks);
        let ollama = backsight_ai::provider("ollama").unwrap();
        let service = backsight_ai::connect_quick(&ollama, "qwen3:8b", &address, None).unwrap();
        let tested = models::speed_test(service).unwrap();
        assert_eq!((tested.model.as_str(), tested.title.as_deref()), ("qwen3:8b", Some("1v3 clutch")));
        assert!(tested.said().starts_with("It works: qwen3:8b answered in"), "{}", tested.said());
        // The load (no messages) then the question, with the same settings: no second load.
        let bodies: Vec<serde_json::Value> = sent
            .try_iter()
            .filter_map(|b| serde_json::from_str(&b).ok())
            .filter(|b: &serde_json::Value| b["messages"].is_array())
            .collect();
        assert_eq!(bodies.len(), 2, "{bodies:?}");
        assert_eq!(bodies[0]["messages"], serde_json::json!([]));
        assert_eq!(bodies[0]["options"], bodies[1]["options"]);
        // As much room as a search, not the short question's own 8,192: its placement compares.
        assert_eq!(bodies[1]["options"]["num_ctx"], 16_384);
        // 30 % on the card, remembered for the model list.
        let kept = live::Speeds::load().ai[&live::ai_key("ollama", "qwen3:8b")];
        assert_eq!(kept.on_card, Some(30));
    }

    #[test]
    fn the_helper_gets_the_words_and_falls_back_to_backsights_own_picks() {
        let _turn = STORE.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        // A folder named with a marker, inside the user's own temp folder (which holds the
        // Windows user name): neither may reach the helper.
        let dir = std::env::temp_dir().join(format!("PathMarker7Q-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        let file = dir.join("Valorant 2026-11-08 14.03.07.mp4");
        fs::write(&file, b"video").unwrap();
        let (size, modified_ms) = stamp(&file).unwrap();
        let found = Found {
            version: VERSION,
            source: file.clone(),
            size,
            modified_ms,
            duration_ms: 600_000,
            length_ms: 30_000,
            moments: vec![Moment { start_ms: 30_000, end_ms: 60_000, score: 100, reasons: vec![Reason::Marker] }],
            helper: None,
            used: Vec::new(),
        };
        // The words, as an earlier search wrote them down.
        // Read by a better model than highlights use: still used, never read again.
        let words = serde_json::json!({ "source": file, "size": size, "modified_ms": modified_ms, "model": "ggml-small-q5_1.bin",
            "said": [{ "start_ms": 41_000, "end_ms": 44_000, "text": "Three of them, I'm alone." }] });
        fs::write(store(&file, "words.json").unwrap(), words.to_string()).unwrap();
        let shorts = |provider: &str, address: &str| backsight_config::Shorts {
            ai_provider: provider.into(),
            ai_model: "qwen3:8b".into(),
            ai_address: address.into(),
            ..backsight_config::Settings::default().shorts
        };
        let picks = r#"{"picks":[{"start_s":40,"end_s":70,"score":91,"title":"1v3 clutch","description":"Alone on B.","why":"You calmly clutch a 1v3"}]}"#;

        let parts = std::slice::from_ref(&found);
        let ask = |markers: &[u64], sh: &backsight_config::Shorts| {
            let settings = backsight_config::Settings { shorts: sh.clone(), ..Default::default() };
            help(parts, &found.moments, markers, 1, Helping::Words, &settings, &Board::new(vec![]), &|_| {})
        };
        let (address, sent) = fake_ollama(picks);
        let h = ask(&[45_000], &shorts("ollama", &address)).unwrap();
        assert_eq!((h.asked, h.words), (true, 5), "a helper on this PC is asked at once");
        let note = h.note.as_deref().unwrap_or_default();
        assert!(note.starts_with("Only 30 % of qwen3:8b fits") && !note.contains("  "), "{note}");
        // Loading the model first, then the question: everything sent, together.
        let sent = sent.try_iter().collect::<Vec<_>>().join(" ");
        assert!(sent.contains("\"messages\":[]"), "the model is loaded first: {sent}");
        let temp = std::env::temp_dir().to_string_lossy().replace('\\', "\\\\");
        assert!(sent.contains("I'm alone") && sent.contains("Valorant"), "the words and the game go: {sent}");
        for bad in ["PathMarker7Q", ".mp4", "\\\\Users", temp.as_str()] {
            assert!(!sent.contains(bad), "{bad} was sent: {sent}");
        }
        assert_eq!((h.picks[0].title.as_str(), h.picks[0].start_ms), ("1v3 clutch", 40_000));

        let closed = {
            let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
            format!("http://{}", l.local_addr().unwrap())
        };
        let h = ask(&[], &shorts("ollama", &closed)).unwrap();
        assert!(h.asked && h.picks.is_empty(), "{h:?}");
        assert_eq!(h.words, 0, "found out before reading the words");
        let note = h.note.unwrap();
        assert!(note.contains("isn't running") && note.ends_with("These are Backsight's own picks."), "{note}");

        let h = ask(&[], &shorts("openai", "https://api.openai.com/v1")).unwrap();
        assert_eq!((h.asked, h.words, h.note), (false, 5, None), "an online one waits for the user's go-ahead");
        assert_eq!(ask(&[], &shorts("off", "")), None, "no helper set up");
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn what_was_kept_before_the_bank_is_learned_once_and_never_changed() {
        let dir = tempfile::tempdir().unwrap();
        let game = format!("Backfill Test {}", std::process::id());
        let mut kept = Vec::new();
        for n in 0..3u8 {
            let video = dir.path().join(format!("{game} 2026-11-0{} 10.00.00.mp4", n + 1));
            fs::write(&video, [n; 32]).unwrap();
            let said =
                vec![backsight_ai::Said { start_ms: 5_000, end_ms: 6_000, text: "We pushed with Sova again.".into() }];
            let w = Words {
                source: video.clone(),
                size: 32,
                modified_ms: 0,
                said,
                read_ms: u64::MAX,
                language: auto(),
                model: standard(),
            };
            let file = store(&video, "words.json").unwrap();
            fs::write(&file, serde_json::to_vec(&w).unwrap()).unwrap();
            kept.push(file);
            if n == 0 {
                let sheet = serde_json::json!({ "from": "0-30000", "rows": [{ "start_ms": 1000, "end_ms": 30000, "keep": false }] });
                keep_sheet(&video, false, &sheet);
                kept.push(store(&video, "sheet.json").unwrap());
            }
        }
        let before: Vec<Vec<u8>> = kept.iter().map(|f| fs::read(f).unwrap()).collect();
        backfill_knowledge();
        let first = dir.path().join(format!("{game} 2026-11-01 10.00.00.mp4"));
        assert_eq!(crate::knowledge::brief(&first).name_list(), ["Sova"], "names heard in three videos");
        let bank = crate::knowledge::bank().unwrap();
        assert!(bank.meta("backfilled").is_some());
        assert!(bank.fixes().iter().any(|&(_, n)| n == 2), "the sheet: one untick and one edge moved");
        let after: Vec<Vec<u8>> = kept.iter().map(|f| fs::read(f).unwrap()).collect();
        assert_eq!(before, after, "read, never changed");
    }
}
