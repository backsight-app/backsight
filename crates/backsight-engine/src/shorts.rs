//! Making a short (ADR 0019): the job, run in its own low-priority process
//! (`backsight.exe --make-short <json>`), the file name it gets and where it goes.

use crate::system;
use backsight_captions::cues::{self, Segment};
use backsight_config::Settings;
use backsight_encode::{
    burn::{self, Captions},
    framing::Facecam,
    mux::free_name,
    short::{self, Framing, LONGEST_MS},
    vertical::Aspect,
};
use serde::{Deserialize, Serialize};
use std::{
    ffi::OsStr,
    fs, io,
    os::windows::{ffi::OsStrExt, process::CommandExt},
    path::{Path, PathBuf},
    process::{Command, Stdio},
};

/// The start mode that makes one short.
pub const CHILD_FLAG: &str = "--make-short";
/// The child's lines start with one of these.
const PROGRESS: &str = "PROGRESS ";
const MADE: &str = "MADE ";
const FAILED: &str = "FAILED ";
/// A plain sentence for the user about how the short was made, before `MADE`.
const NOTE: &str = "NOTE ";
/// What the knowledge bank changed in the short ([`backsight_knowledge::Used`] JSON), before `MADE`.
const USED: &str = "USED ";
/// Told when the graphics card's encoder failed and x264 made the short.
pub const X264_NOTE: &str = "Your graphics card couldn't make this short, so your processor made it instead. That's slower, but it looks the same.";
/// The half-written file, printed before making starts, so whoever kills the job can delete it.
const PART: &str = "PART ";
/// What a short's file name ends with: `<title> (short).mp4`.
const SUFFIX: &str = " (short)";
/// The whole path stays under this many characters (UTF-16, as Windows counts), with room for ` (99)`.
const MAX_PATH: usize = 240;
const NUMBER_ROOM: usize = 5;
const NO_FOLDER: &str =
    "Windows didn't tell Backsight where your Videos folder is. Pick a folder for clips on Backsight's General page.";
const COULDNT: &str = "Backsight couldn't make the short. Try again, or try another part of the video.";
const FULL: &str = "The drive for your clips is almost full. Free up some space and try again.";
/// A description is cut to this many characters (sites take about 5,000; the command line 32,000).
const MAX_DESCRIPTION: usize = 5_000;
/// An edge inside a sentence moves to that sentence's start or end when it is at most this far.
const SNAP_MS: u64 = 3_000;

/// One short to make.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Request {
    /// Any readable video.
    pub source: PathBuf,
    pub start_ms: u64,
    /// After `start_ms`, at most 180 s after it.
    pub end_ms: u64,
    /// `"9:16"`, `"4:5"` or `"1:1"` ([`Aspect::from_setting`]).
    pub shape: String,
    /// Untrusted text (the user's or a helper's), used for the file name.
    pub title: String,
    /// The crop follows the action (ADR 0021). Set by Backsight when the short is asked for (the
    /// Shorts page's setting); shorts asked for before it existed were centred, and stay so.
    #[serde(default)]
    pub follow: bool,
    /// The webcam's box, remembered for the video's game ([`facecam_of`]), set with `follow`.
    #[serde(default)]
    pub facecam: Option<Facecam>,
    /// Captions in the picture: the sheet's switch, else set with `follow` from the setting
    /// ([`Settings::shorts_captions`]); `None` (asked for before it existed): the setting then.
    #[serde(default)]
    pub captions: Option<bool>,
    /// The title big at the top for the first 3 seconds: the sheet's switch; `None` (asked for
    /// before it existed): the `shorts.title_on_screen` setting then.
    #[serde(default)]
    pub title_on_screen: Option<bool>,
    /// The AI helper's description to paste with the short (untrusted text), kept with the made
    /// short for the Library's Copy title and description ([`MADE_SHEET`]).
    #[serde(default)]
    pub description: Option<String>,
    /// What kind of video it is (`videoKinds` in `content/encoders.json`): the sheet's choice, else
    /// the one remembered for its game ([`video_kind_of`]); `None` (asked for before kinds existed,
    /// or never chosen): "other", framed as before.
    #[serde(default)]
    pub kind: Option<String>,
}

/// One short in the record of shorts not made yet (`%APPDATA%\Backsight\shorts-jobs.json`), so
/// they are made after Backsight quits or crashes. `tries`: how often its process was running when
/// Backsight ended without quitting cleanly (a power cut, End task, a crash). Each short runs in a
/// process of its own, so a crash in the file ends only that process (and the short fails); still,
/// one that was running at two such ends in a row is not started again by itself, in case it is
/// what takes the PC down (a graphics driver crash). `part`: its half-written file.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
struct Job {
    request: Request,
    tries: u32,
    #[serde(default)]
    part: Option<PathBuf>,
}

/// Starts after which a short isn't picked up again by itself.
const MOST_TRIES: u32 = 2;

/// The record's place. Tests share one file of their own.
fn jobs_path() -> Option<PathBuf> {
    if cfg!(test) {
        return Some(std::env::temp_dir().join(format!("backsight-shorts-jobs-{}.json", std::process::id())));
    }
    backsight_config::app_dir().ok().map(|d| d.join("shorts-jobs.json"))
}

fn jobs<T>(change: impl FnOnce(&mut Vec<Job>) -> T) -> T {
    crate::vertical::edit_at(jobs_path(), change)
}

/// Writes these shorts down as asked for (once each).
pub fn note_asked(requests: &[Request]) {
    jobs(|j| {
        for r in requests {
            if !j.iter().any(|x| &x.request == r) {
                j.push(Job { request: r.clone(), tries: 0, part: None });
            }
        }
    });
}

/// `request`'s process started (`true`), or was stopped on purpose and waits again (`false`:
/// quitting, a recording starting).
pub fn note_started(request: &Request, started: bool) {
    jobs(|j| {
        for x in j.iter_mut().filter(|x| &x.request == request) {
            x.tries = if started { x.tries + 1 } else { x.tries.saturating_sub(1) };
        }
    });
}

/// `request`'s half-written file, as its process printed it.
pub fn note_part(request: &Request, part: &Path) {
    jobs(|j| j.iter_mut().filter(|x| &x.request == request).for_each(|x| x.part = Some(part.to_path_buf())));
}

/// `request` is made, failed or cancelled: off the record.
pub fn note_done(request: &Request) {
    jobs(|j| j.retain(|x| &x.request != request));
}

/// Every short of `source` not made yet is cancelled.
pub fn note_cancelled(source: &Path) {
    jobs(|j| j.retain(|x| x.request.source != source));
}

/// At start: the shorts still to make, and those given up on (running at [`MOST_TRIES`] ends of
/// Backsight in a row; taken off the record). Half-written files are deleted and shorts of
/// videos that are gone dropped, as are shorts made just before Backsight ended (their `.part`
/// is gone and the short of that name is there).
pub fn pickup() -> (Vec<Request>, Vec<Request>) {
    jobs(|j| {
        let made =
            |p: &Path| p.extension().is_some_and(|e| e == "part") && !p.exists() && p.with_extension("").is_file();
        j.retain(|x| !x.part.as_deref().is_some_and(made));
        for part in j.iter_mut().filter_map(|x| x.part.take()) {
            if part.extension().is_some_and(|e| e == "part") && part.is_file() {
                let _ = fs::remove_file(part);
            }
        }
        j.retain(|x| x.request.source.is_file());
        let (given_up, resume): (Vec<Job>, Vec<Job>) = j.drain(..).partition(|x| x.tries >= MOST_TRIES);
        *j = resume.clone();
        (resume.into_iter().map(|x| x.request).collect(), given_up.into_iter().map(|x| x.request).collect())
    })
}

/// `title` made safe for a Windows file name: no `\ / : * ? " < > |`, control characters, emoji or
/// other invisible characters; no dots or spaces at either end; never a reserved device name;
/// "Short" when nothing is left.
pub fn safe_title(title: &str) -> String {
    let kept: String = title.chars().map(|c| if c.is_whitespace() { ' ' } else { c }).filter(|&c| allowed(c)).collect();
    let mut t = kept.split(' ').filter(|w| !w.is_empty()).collect::<Vec<_>>().join(" ");
    t = t.trim_matches(['.', ' ']).to_owned();
    if t.is_empty() {
        return "Short".into();
    }
    // Windows 10 reads `NUL.final` as the device `NUL`: what counts is the text before the first dot.
    let first = t.find('.').unwrap_or(t.len());
    if reserved(t[..first].trim_end()) {
        t.insert_str(first, " short");
    }
    t
}

fn allowed(c: char) -> bool {
    !c.is_control()
        && !matches!(c, '\\' | '/' | ':' | '*' | '?' | '"' | '<' | '>' | '|')
        && !matches!(u32::from(c),
            0x200B..=0x200F | 0x202A..=0x202E | 0x2060..=0x206F | 0xFEFF // zero-width and direction marks
            | 0x20E3 | 0xFE00..=0xFE0F | 0xE0000..=0xE007F // keycaps, emoji styles, tags
            | 0x2600..=0x27BF | 0x2B00..=0x2BFF | 0x1F000..=0x1FAFF // symbols and emoji
            | 0xE000..=0xF8FF | 0xF0000.. // private use
        )
}

/// `CON`, `PRN`, `AUX`, `NUL`, `COM0`-`COM9`, `LPT0`-`LPT9` and `COM¹²³`, `LPT¹²³`, in any case.
fn reserved(name: &str) -> bool {
    let n = name.to_ascii_uppercase();
    matches!(n.as_str(), "CON" | "PRN" | "AUX" | "NUL")
        || ["COM", "LPT"].iter().any(|d| {
            let mut rest = n.strip_prefix(d).unwrap_or_default().chars();
            matches!((rest.next(), rest.next()), (Some('0'..='9' | '¹' | '²' | '³'), None))
        })
}

/// The game a video is of, to remember its webcam box, kind of video and facts by.
pub use backsight_knowledge::game_of;
use backsight_knowledge::inside;

/// Where the short will be written (before ` (2)` de-duplication): `<safe title> (short).mp4` next to
/// the source when the source is inside `clips_folder`, else `<clips_folder>\Shorts\`.
pub fn output_path(req: &Request, clips_folder: &Path) -> PathBuf {
    let folder = match req.source.parent() {
        Some(p) if inside(&req.source, clips_folder) => p.to_path_buf(),
        _ => clips_folder.join("Shorts"),
    };
    let fixed = wide_len(folder.as_os_str()) + 1 + SUFFIX.len() + ".mp4".len() + NUMBER_ROOM;
    let mut title = safe_title(&req.title);
    let room = MAX_PATH.saturating_sub(fixed).max(1);
    if title.encode_utf16().count() > room {
        let mut used = 0;
        title = title
            .chars()
            .take_while(|c| {
                used += c.len_utf16();
                used <= room
            })
            .collect();
        title = safe_title(&title);
    }
    folder.join(format!("{title}{SUFFIX}.mp4"))
}

/// Length as Windows counts it (UTF-16 units).
fn wide_len(s: &OsStr) -> usize {
    s.encode_wide().count()
}

/// Whether a file name is a short (`... (short).mp4`, also `... (short) (2).mp4`).
pub fn is_short(path: &Path) -> bool {
    let name = path.file_name().unwrap_or_default().to_string_lossy().to_lowercase();
    let Some(stem) = name.strip_suffix(".mp4") else { return false };
    // Drops a ` (2)` the de-duplication added.
    let stem = match stem.rsplit_once(" (") {
        Some((s, n)) if n.strip_suffix(')').is_some_and(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit())) => {
            s
        }
        _ => stem,
    };
    stem.ends_with(SUFFIX) && stem.len() > SUFFIX.len()
}

/// The making process: no window, below-normal priority from the start, progress and answer on
/// stdout ([`progress`] and [`answer`] read them). The request travels as one JSON argument.
pub fn command(exe: &Path, req: &Request) -> Command {
    const BELOW_NORMAL_PRIORITY_CLASS: u32 = 0x4000;
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    // The title is cut to a file name's length anyway; keeps the command line far under its limit.
    let req = Request {
        title: req.title.chars().take(MAX_PATH).collect(),
        description: req.description.as_ref().map(|d| d.chars().take(MAX_DESCRIPTION).collect()),
        ..req.clone()
    };
    let mut c = Command::new(exe);
    c.arg(CHILD_FLAG)
        .arg(serde_json::to_string(&req).expect("a request is always JSON"))
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .creation_flags(BELOW_NORMAL_PRIORITY_CLASS | CREATE_NO_WINDOW);
    c
}

/// Starts the making process, ended with Backsight even if Backsight crashes.
pub fn spawn(exe: &Path, req: &Request) -> io::Result<std::process::Child> {
    let child = command(exe, req).spawn()?;
    crate::job::kill_on_exit(&child);
    Ok(child)
}

/// Makes `req` in this process with the user's settings, telling `progress` the percent done.
pub fn make(req: &Request, progress: &mut dyn FnMut(u8)) -> Result<short::Made, String> {
    if req.end_ms <= req.start_ms {
        return Err("The short ends before it starts. Pick the part again.".into());
    }
    if req.end_ms - req.start_ms > LONGEST_MS {
        return Err(format!("A short is at most {} minutes long. Pick a shorter part.", LONGEST_MS / 60_000));
    }
    if !req.source.is_file() {
        let name = req.source.file_name().unwrap_or_default().to_string_lossy();
        return Err(format!("Backsight can't find \"{name}\" any more."));
    }
    short::check(&req.source)?;
    if let Some(duration_ms) = backsight_encode::media::probe(&req.source).ok().and_then(|i| i.duration_ms)
        && req.start_ms >= duration_ms
    {
        return Err("The part you picked starts after the video ends. Pick the part again.".into());
    }
    let settings = Settings::load().unwrap_or_else(|e| {
        tracing::warn!("shorts: settings not read ({e}); using the defaults");
        Settings::default()
    });
    let folder = settings.general.video_dir().ok_or(NO_FOLDER)?;
    let planned = output_path(req, &folder);
    let parent = planned.parent().expect("output_path names a folder");
    fs::create_dir_all(parent).map_err(|e| {
        tracing::warn!("shorts: can't create {}: {e}", parent.display());
        format!(
            "Backsight can't write to \"{}\". Pick another folder for clips on Backsight's General page.",
            parent.display()
        )
    })?;
    if system::disk_space(parent).is_some_and(|(free, _)| free < room_for(req.end_ms - req.start_ms)) {
        return Err(FULL.into());
    }
    let stem = planned.file_stem().unwrap_or_default().to_string_lossy().into_owned();
    // A killed job's `.part` is deleted by whoever stopped it, or at the next start (`pickup`).
    let dst = free_name(parent, &stem, "mp4", None);
    println!("{PART}{}.part", dst.display());
    let encoder = short::h264_for(&settings.video.encoder);
    let mode = backsight_encode::Catalog::get().video_kind(req.kind.as_deref().unwrap_or_default()).framing;
    // What the knowledge bank (ADR 0022) changes, each said on a USED line.
    let mut used = Vec::new();
    let hud = if req.follow && mode.hud() { crate::knowledge::known_hud(&req.source) } else { None };
    let (hud, hud_line) = hud.unzip();
    let shape =
        Framing { shape: Aspect::from_setting(&req.shape), follow: req.follow, facecam: req.facecam, mode, hud };
    let mut range = (req.start_ms, req.end_ms);
    let mut cues = Vec::new();
    if req.captions.unwrap_or_else(|| settings.shorts_captions()) {
        let brief = crate::knowledge::brief(&req.source);
        match backsight_captions::model::dir().and_then(|models| {
            spoken(&req.source, range, &settings.audio.captions_language, &models, &brief.name_list())
        }) {
            Ok(said) => {
                let (said, left_out) =
                    crate::knowledge::without_voice_lines(said, |s| s.text.as_str(), &brief, "the captions");
                // shortcut: also said when a clip's saved captions were reused (no listening), say it only
                // when listening ran if that misleads.
                used.extend(crate::knowledge::names_used(&brief));
                used.extend(left_out);
                range = snap(&cues::sentences(&said), range);
                cues = short_cues(&said, range);
            }
            Err(e) => tracing::warn!("shorts: no captions for {}: {e}", req.source.display()),
        }
    }
    let look = backsight_encode::catalog::Catalog::get().caption_look(&settings.shorts.caption_style);
    let mut captions = Captions::styled(cues, title_cue(req, &settings), look);
    let made =
        short::make_short(&req.source, &dst, encoder, range, shape, captions.as_mut(), progress).map_err(|e| {
            tracing::warn!("shorts: making {} failed: {e}", dst.display());
            COULDNT.to_owned()
        })?;
    // Said only when the map fitted this video and was used.
    used.extend(hud_line.filter(|_| made.knew_hud));
    if let Some(hud) = made.hud {
        crate::knowledge::learn_hud(&req.source, hud);
    }
    for u in &used {
        if let Ok(j) = serde_json::to_string(u) {
            println!("{USED}{j}");
        }
    }
    // Written also without one, so an older short deleted from this same path doesn't lend it its own.
    // shortcut: renaming the short in Explorer loses its description, keep it in the file's tags if
    // users rename shorts before posting.
    let description = req.description.as_deref().map(str::trim).unwrap_or_default();
    crate::highlights::keep_sheet(
        &made.path,
        true,
        &serde_json::json!({ "from": MADE_SHEET, "description": description }),
    );
    Ok(made)
}

/// What a made short's own entry in the sheets store says it is: `sheet_for("<short>|manual")`, a
/// key no sheet uses (shorts can't be made from shorts), gives the Library its description.
const MADE_SHEET: &str = "made";

/// The cue that puts `req`'s title at the top of the short for its first 3 seconds, when the
/// sheet's switch says so (else the setting); `None` when it is off or there is no title.
fn title_cue(req: &Request, settings: &Settings) -> Option<burn::Cue> {
    req.title_on_screen.unwrap_or(settings.shorts.title_on_screen).then(|| burn::title_cue(&req.title)).flatten()
}

/// Sets how `req` is framed, when it is asked for: following the action as the Shorts page says,
/// and the webcam box remembered for its video's game (ADR 0021).
pub fn frame(req: &mut Request, settings: &Settings) {
    req.follow = settings.shorts.follow_action;
    // The sheet sends its switch (a save of the setting may still be under way); else the setting.
    req.captions = req.captions.or(Some(settings.shorts_captions()));
    req.title_on_screen = req.title_on_screen.or(Some(settings.shorts.title_on_screen));
    let game = settings.general.video_dir().map(|_| crate::knowledge::game(&req.source));
    req.facecam = game.as_deref().and_then(facecam_of);
    // The sheet sends its choice; a short made by itself (after a recording) takes the game's.
    req.kind = req.kind.take().or_else(|| game.as_deref().and_then(video_kind_of));
}

/// One game's webcam box, in `%APPDATA%\Backsight\facecams.json`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
struct Remembered {
    game: String,
    facecam: Facecam,
}

fn facecams_path() -> Option<PathBuf> {
    if cfg!(test) {
        return Some(std::env::temp_dir().join(format!("backsight-facecams-{}.json", std::process::id())));
    }
    backsight_config::app_dir().ok().map(|d| d.join("facecams.json"))
}

/// Changes the remembered boxes: written temp-then-rename; a damaged file is set aside, never
/// written over ([`crate::vertical::edit_at`]).
fn facecams<T>(change: impl FnOnce(&mut Vec<Remembered>) -> T) -> T {
    crate::vertical::edit_at(facecams_path(), change)
}

/// The webcam box remembered for `game`.
pub fn facecam_of(game: &str) -> Option<Facecam> {
    facecams(|all| all.iter().find(|r| r.game.to_lowercase() == game.to_lowercase()).map(|r| r.facecam))
}

/// Remembers `facecam` for `game` (`None` forgets it). A box that isn't one (outside the picture,
/// too small, not a number) is refused.
pub fn remember_facecam(game: &str, facecam: Option<Facecam>) -> Result<(), String> {
    if facecam.is_some_and(|f| f.pixels(1920, 1080).is_none()) {
        return Err("That box is too small. Draw it around the whole webcam.".into());
    }
    facecams(|all| {
        all.retain(|r| r.game.to_lowercase() != game.to_lowercase());
        all.extend(facecam.map(|facecam| Remembered { game: game.to_owned(), facecam }));
    });
    Ok(())
}

/// One game's kind of video, in `%APPDATA%\Backsight\video-kinds.json`: where kinds were kept
/// before the knowledge bank, which reads it once; still used when the bank can't be opened.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
struct Kind {
    game: String,
    kind: String,
}

pub(crate) fn kinds_path() -> Option<PathBuf> {
    if cfg!(test) {
        return Some(std::env::temp_dir().join(format!("backsight-video-kinds-{}.json", std::process::id())));
    }
    backsight_config::app_dir().ok().map(|d| d.join("video-kinds.json"))
}

/// Changes the remembered kinds: written temp-then-rename; a damaged file is set aside, never
/// written over ([`crate::vertical::edit_at`]).
fn kinds<T>(change: impl FnOnce(&mut Vec<Kind>) -> T) -> T {
    crate::vertical::edit_at(kinds_path(), change)
}

/// The kind of video last chosen for `game`; `None` when never chosen (or no longer one Backsight
/// knows: an older or newer Backsight's).
pub fn video_kind_of(game: &str) -> Option<String> {
    let known = |k: &str| backsight_encode::Catalog::get().video_kinds.iter().any(|v| v.value == k);
    crate::knowledge::video_kind(game)
        .unwrap_or_else(|| {
            kinds(|all| all.iter().find(|r| r.game.to_lowercase() == game.to_lowercase()).map(|r| r.kind.clone()))
        })
        .filter(|k| known(k))
}

/// Remembers `kind` for `game`, suggested for its next video. A kind Backsight doesn't know is refused.
pub fn remember_video_kind(game: &str, kind: &str) -> Result<(), String> {
    if !backsight_encode::Catalog::get().video_kinds.iter().any(|v| v.value == kind) {
        return Err(format!("Backsight doesn't know the kind of video \"{kind}\"."));
    }
    if crate::knowledge::choose_video_kind(game, kind) {
        return Ok(());
    }
    kinds(|all| {
        all.retain(|r| r.game.to_lowercase() != game.to_lowercase());
        all.push(Kind { game: game.to_owned(), kind: kind.to_owned() });
    });
    Ok(())
}

/// The most a short `len_ms` long can take on disk: the 25 Mbps cap of the short profile with
/// room for sound and the index, plus 50 MB to spare.
fn room_for(len_ms: u64) -> u64 {
    len_ms * 26_000_000 / 8 / 1000 + 50_000_000
}

/// What is said in and up to [`SNAP_MS`] around `range` of `source` (times from the file's start):
/// the microphone's own track when the file has one, else the mix. With the spoken language on
/// "auto" and no Best captions downloaded, a clip's own captions file is used when it has any words: no second listen, and the
/// user's edits to it are kept.
// shortcut: a captions file holds display cues; their words rejoin into sentences by punctuation and
// pauses, so a cue break with neither can still read as a sentence end for snapping.
fn spoken(
    source: &Path,
    range: (u64, u64),
    language: &str,
    models: &Path,
    names: &[String],
) -> Result<Vec<Segment>, String> {
    let window = around(range);
    // shortcut: a saved .srt doesn't say its language, so it is reused only when the language is
    // detected anyway ("auto"); record the .srt's language if a chosen language should reuse it too.
    // Best captions are for shorts: a clip's .srt was made with a lesser model.
    let best = backsight_captions::model::has(models, &backsight_captions::model::BEST);
    let saved = (language == "auto" && !best)
        .then(|| std::fs::read_to_string(backsight_captions::captions_path(source)).map(|t| burn::parse_srt(&t)).ok())
        .flatten();
    if let Some(said) = saved
        && !said.is_empty()
    {
        return Ok(srt_words(said, window));
    }
    let tracks = backsight_encode::media::probe(source)?.audio_tracks as usize;
    backsight_captions::words(source, speech_track(tracks), window, models, language, true, names)
}

/// `range` and up to [`SNAP_MS`] either side: what is listened to for a short's words. The request's
/// times are untrusted (the window, the jobs file), so it stops at the largest time.
fn around((start, end): (u64, u64)) -> (u64, u64) {
    (start.saturating_sub(SNAP_MS), end.saturating_add(SNAP_MS))
}

/// The words of a saved captions file's cues (`said`) that are inside `window` (ms).
fn srt_words(said: Vec<burn::Cue>, window: (u64, u64)) -> Vec<Segment> {
    let ms = |us: i64| (us / 1000) as u64;
    let pieces: Vec<Segment> = said
        .into_iter()
        .map(|c| Segment { start_ms: ms(c.start_us), end_ms: ms(c.end_us), text: c.text, no_speech: 0.0 })
        .filter(|s| s.end_ms > window.0 && s.start_ms < window.1)
        .collect();
    // shortcut: a saved file has no word times, so each word gets its share of its cue by
    // length; save word times beside it if shorts from clips show captions off by a word.
    cues::split_words(&pieces)
}

/// Every reader of a short's files and lines on `text`, for `fuzz/`: the jobs record, one request
/// (the making process's argument), the remembered webcam boxes, the making process's stdout, and
/// a captions file read back for the words of the short `start_ms` + `len_ms`.
#[cfg(fuzzing)]
pub(crate) fn fuzz(text: &str, start_ms: u64, len_ms: u64) {
    let requests: Vec<Request> = match serde_json::from_str::<Vec<Job>>(text) {
        Ok(jobs) => jobs.into_iter().map(|j| j.request).collect(),
        Err(_) => serde_json::from_str::<Request>(text).into_iter().collect(),
    };
    for r in &requests {
        let clips = Path::new(r"C:\Users\Someone\Videos");
        let out = output_path(r, clips);
        assert!(is_short(&out), "{out:?}");
        if !inside(&r.source, clips) {
            assert!(wide_len(out.as_os_str()) + NUMBER_ROOM <= MAX_PATH, "{out:?}");
        }
        let _ = game_of(&r.source, clips);
        let c = command(Path::new("backsight.exe"), r);
        let arg = c.get_args().nth(1).and_then(|a| a.to_str()).expect("the request argument");
        let back: Request = serde_json::from_str(arg).expect("a request reads back");
        assert_eq!(
            (&back.source, back.start_ms, back.end_ms, &back.shape),
            (&r.source, r.start_ms, r.end_ms, &r.shape)
        );
        let _ = r.facecam.map(|f| f.pixels(1920, 1080));
    }
    if let Ok(all) = serde_json::from_str::<Vec<Remembered>>(text) {
        let _ = all.iter().map(|r| r.facecam.pixels(1920, 1080)).count();
    }
    let _ = (part(text), note(text), used(text), progress(text), answer(text));

    // A range `make` accepts: 1 s to LONGEST_MS.
    let Some(end_ms) = start_ms.checked_add(1_000 + len_ms % (LONGEST_MS - 999)) else { return };
    let range = (start_ms, end_ms);
    let said = srt_words(burn::parse_srt(text), around(range));
    let (start, end) = snap(&cues::sentences(&said), range);
    assert!(start < end && end - start <= LONGEST_MS, "{range:?} -> {start}..{end}");
    for c in short_cues(&said, (start, end)) {
        assert!(0 <= c.start_us && c.start_us < c.end_us, "{c:?}");
        assert!(c.words.iter().all(|(_, r)| c.text.get(r.clone()).is_some()), "{c:?}");
    }
}

/// The track to read speech from in a file with `tracks` sound tracks: the microphone's own when
/// there is one (`None`, the captions' default), else the mix.
pub fn speech_track(tracks: usize) -> Option<usize> {
    let voice = backsight_highlights::sources(tracks).last() == Some(&backsight_highlights::Source::Voice);
    if voice { None } else { Some(0) }
}

/// `range` with an edge that cuts a sentence moved to that sentence's start or end, whichever is
/// within [`SNAP_MS`] (taking in the whole sentence first), never past [`LONGEST_MS`]. Leaving a
/// sentence out never makes the short shorter than 1 s or than half the picked length.
fn snap(said: &[Segment], (mut start, mut end): (u64, u64)) -> (u64, u64) {
    let cut = |at: u64| said.iter().find(|s| s.start_ms < at && at < s.end_ms);
    let shortest = 1_000.max((end - start) / 2);
    if let Some(s) = cut(start) {
        if start - s.start_ms <= SNAP_MS && end - s.start_ms <= LONGEST_MS {
            start = s.start_ms;
        } else if s.end_ms - start <= SNAP_MS && s.end_ms + shortest <= end {
            start = s.end_ms;
        }
    }
    if let Some(s) = cut(end) {
        if s.end_ms - end <= SNAP_MS && s.end_ms - start <= LONGEST_MS {
            end = s.end_ms;
        } else if end - s.start_ms <= SNAP_MS && s.start_ms >= start + shortest {
            end = s.start_ms;
        }
    }
    (start, end)
}

/// The captions of the words `said` (one segment each) inside `range`, a few at a time, timed
/// from its start. A word said before the short starts or once it has ended never shows.
/// Each caption carries when its words are said, for styles that light up the word being said.
fn short_cues(said: &[Segment], (start, end): (u64, u64)) -> Vec<burn::Cue> {
    let inside: Vec<Segment> = said.iter().filter(|w| w.start_ms >= start && w.start_ms < end).cloned().collect();
    let us = |ms: u64| (ms.saturating_sub(start) * 1000) as i64;
    cues::timed_word_cues(&inside)
        .into_iter()
        .map(|(c, starts)| {
            let text = c.lines.join(" ");
            // The words are joined with single spaces; another count (a word holding a space) lights none.
            let mut at = 0;
            let places: Vec<std::ops::Range<usize>> = text
                .split(' ')
                .map(|w| {
                    let r = at..at + w.len();
                    at = r.end + 1;
                    r
                })
                .collect();
            // A "word" of a script written without spaces is a whole phrase: lit all the time, so none is.
            let phrase = places.len() == 1 && text.chars().any(cues::unspaced);
            let words = if places.len() == starts.len() && !phrase {
                starts.iter().map(|&s| us(s)).zip(places).collect()
            } else {
                Vec::new()
            };
            burn::Cue { start_us: us(c.start_ms), end_us: us(c.end_ms.min(end).max(start)), text, words }
        })
        .filter(|c| c.end_us > c.start_us)
        .collect()
}

/// `backsight.exe --make-short <json>`: makes the short in background mode, printing
/// `PROGRESS <0-100>` lines as it goes, then `MADE <full path>` (after `NOTE <plain sentence>`
/// when x264 stood in for the graphics card) or `FAILED <plain message>`.
/// Returns the exit code.
pub fn child_process() -> i32 {
    let _background = system::background_mode();
    crate::highlights::backfill_knowledge();
    let line = match std::env::args().nth(2).map(|a| serde_json::from_str::<Request>(&a)) {
        Some(Ok(req)) => match make(&req, &mut |p| println!("{PROGRESS}{p}")) {
            Ok(made) => {
                if made.x264_instead {
                    println!("{NOTE}{X264_NOTE}");
                }
                format!("{MADE}{}", made.path.display())
            }
            Err(e) => format!("{FAILED}{e}"),
        },
        _ => format!("{FAILED}usage: {CHILD_FLAG} <json>"),
    };
    println!("{line}");
    i32::from(line.starts_with(FAILED))
}

/// The half-written file named in one stdout line.
pub fn part(line: &str) -> Option<PathBuf> {
    line.strip_prefix(PART).map(|p| PathBuf::from(p.trim_end())).filter(|p| p.extension().is_some_and(|e| e == "part"))
}

/// The note for the user in one stdout line.
pub fn note(line: &str) -> Option<String> {
    line.strip_prefix(NOTE).map(|n| n.trim_end().to_owned()).filter(|n| !n.is_empty())
}

/// What the knowledge bank changed, from one stdout line.
pub fn used(line: &str) -> Option<backsight_knowledge::Used> {
    serde_json::from_str(line.strip_prefix(USED)?.trim_end()).ok()
}

/// Progress percent from one stdout line.
pub fn progress(line: &str) -> Option<u8> {
    line.strip_prefix(PROGRESS)?.trim().parse().ok().filter(|p| *p <= 100)
}

/// The final answer from the whole stdout; `None` if the process printed none (killed or crashed).
pub fn answer(stdout: &str) -> Option<Result<PathBuf, String>> {
    let line = stdout.lines().rev().find(|l| l.starts_with(MADE) || l.starts_with(FAILED))?;
    Some(match line.strip_prefix(MADE) {
        Some(path) => Ok(PathBuf::from(path.trim_end())),
        None => Err(line[FAILED.len()..].trim_end().to_owned()),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_short_at_the_largest_time_listens_up_to_it() {
        // Found by fuzzing: the request's end plus the snapping room overflowed.
        assert_eq!(around((u64::MAX - 1_000, u64::MAX)), (u64::MAX - 4_000, u64::MAX));
        assert_eq!(around((1_000, 31_000)), (0, 34_000));
    }

    #[test]
    fn a_clips_own_captions_are_read_instead_of_listening_again() {
        let dir = tempfile::tempdir().unwrap();
        let clip = dir.path().join("clip.mp4"); // no video: listening would fail
        let said = [
            Segment { start_ms: 1_000, end_ms: 2_000, text: "too early".into(), no_speech: 0.0 },
            Segment { start_ms: 11_000, end_ms: 12_000, text: "ending 3 s before".into(), no_speech: 0.0 },
            Segment { start_ms: 20_000, end_ms: 22_000, text: "in the pick".into(), no_speech: 0.0 },
            Segment { start_ms: 31_000, end_ms: 32_000, text: "just after".into(), no_speech: 0.0 },
            Segment { start_ms: 33_000, end_ms: 34_000, text: "starting 3 s after".into(), no_speech: 0.0 },
        ];
        std::fs::write(backsight_captions::captions_path(&clip), cues::srt(&cues::cues(&said))).unwrap();
        let got = spoken(&clip, (15_000, 30_000), "auto", dir.path(), &[]).unwrap();
        let words = got.iter().map(|s| s.text.as_str()).collect::<Vec<_>>();
        assert_eq!(words, ["in", "the", "pick", "just", "after"], "word by word, up to 3 s around");
        assert!(got[..3].windows(2).all(|w| w[0].end_ms == w[1].start_ms) && got[0].start_ms == 20_000);
        assert!(spoken(&clip, (15_000, 30_000), "ja", dir.path(), &[]).is_err(), "a chosen language listens again");
        std::fs::write(backsight_captions::captions_path(&clip), "").unwrap();
        assert!(
            spoken(&clip, (15_000, 30_000), "auto", dir.path(), &[]).is_err(),
            "an empty captions file means listening"
        );
    }

    #[test]
    fn the_title_goes_on_screen_only_when_asked_for() {
        let mut settings = Settings::default();
        let asked = |on| Request { title_on_screen: on, ..req("a.mp4", "No way\nhe lived") };
        assert!(!settings.shorts.title_on_screen, "off by default");
        assert_eq!(title_cue(&asked(None), &settings), None, "off: nothing is added");
        assert_eq!(title_cue(&asked(Some(false)), &settings), None);
        let cue = title_cue(&asked(Some(true)), &settings).unwrap();
        assert_eq!((cue.start_us, cue.end_us, cue.text.as_str()), (0, 3_000_000, "No way he lived"));
        settings.shorts.title_on_screen = true;
        assert_eq!(title_cue(&asked(None), &settings), Some(cue), "an old request follows the setting");
        assert_eq!(title_cue(&asked(Some(false)), &settings), None, "the sheet's switch wins");
        assert_eq!(title_cue(&Request { title: " ".into(), ..asked(Some(true)) }, &settings), None, "no title");
        let mut framed = asked(None);
        frame(&mut framed, &settings);
        assert_eq!(framed.title_on_screen, Some(true));
    }

    fn req(source: &str, title: &str) -> Request {
        Request {
            source: source.into(),
            start_ms: 0,
            end_ms: 30_000,
            shape: "9:16".into(),
            title: title.into(),
            follow: false,
            facecam: None,
            captions: None,
            title_on_screen: None,
            description: None,
            kind: None,
        }
    }

    #[test]
    fn a_games_kind_of_video_is_remembered_and_suggested() {
        // Kept in the knowledge bank (tests share one per run): names of their own.
        assert_eq!(video_kind_of("Kinds Valorant"), None, "never chosen");
        remember_video_kind("Kinds Valorant", "fps").unwrap();
        remember_video_kind("Kinds Just Chatting", "talking").unwrap();
        assert_eq!(video_kind_of("KINDS VALORANT").as_deref(), Some("fps"), "case doesn't matter");
        remember_video_kind("kinds valorant", "action").unwrap();
        assert_eq!(video_kind_of("Kinds Valorant").as_deref(), Some("action"), "the last choice");
        remember_video_kind("Kinds Valorant", "fps").unwrap();
        assert_eq!(video_kind_of("Kinds Valorant").as_deref(), Some("fps"), "chosen again");
        assert_eq!(video_kind_of("Kinds Just Chatting").as_deref(), Some("talking"), "the other game keeps its own");
        assert!(remember_video_kind("Kinds Valorant", "dance").is_err(), "not a kind Backsight knows");
        // The AI helper is told the kind saved under the same name the sheet uses, also for a video
        // whose name isn't a Backsight recording's.
        let settings = Settings::default();
        let told =
            |name: &str| crate::highlights::kind_told(Path::new(&format!(r"C:\elsewhere\{name}.mp4")), &settings);
        remember_video_kind("Kinds Valorant", "action").unwrap();
        assert_eq!(told("Kinds Valorant 2026-11-21 20.15.03"), "a third-person or action game");
        remember_video_kind("Kinds Hunger Games In Real Life", "irl").unwrap();
        assert_eq!(told("Kinds Hunger Games In Real Life"), "a real-life video: a challenge, vlog or IRL stream");
        assert_eq!(told("Kinds Never chosen"), "", "nothing chosen: nothing said");
        // A kind from another Backsight in the bank is no suggestion.
        let bank = crate::knowledge::bank().unwrap();
        let subject = backsight_knowledge::game_subject("Kinds Dota 2");
        let fact = backsight_knowledge::Fact { subject: &subject, kind: "video-kind", key: "dance", value: "{}" };
        bank.add(None, fact, 0, backsight_knowledge::How::Fix, backsight_knowledge::now_ms()).unwrap();
        assert_eq!(video_kind_of("Kinds Dota 2"), None);
    }

    #[test]
    fn a_requests_kind_picks_its_framing_and_old_requests_frame_as_before() {
        let mode = |kind: Option<&str>| backsight_encode::Catalog::get().video_kind(kind.unwrap_or_default()).framing;
        use backsight_encode::framing::Mode;
        assert_eq!(mode(None), Mode::Action, "asked for before kinds existed");
        assert_eq!(mode(Some("fps")), Mode::Crosshair);
        assert_eq!(mode(Some("irl")), Mode::Faces);
        assert_eq!(mode(Some("from a newer Backsight")), Mode::Action);
        let with = Request { kind: Some("strategy".into()), ..req("a.mp4", "a") };
        let back: Request = serde_json::from_str(&serde_json::to_string(&with).unwrap()).unwrap();
        assert_eq!(back.kind.as_deref(), Some("strategy"), "the kind travels to the making process");
        // The sheet's choice is kept as it is.
        let mut framed = with.clone();
        frame(&mut framed, &Settings::default());
        assert_eq!(framed.kind.as_deref(), Some("strategy"));
    }

    #[test]
    fn jobs_written_before_framing_are_still_read_and_stay_centred() {
        let old = r#"[{"request":{"source":"C:\\v\\a.mp4","start_ms":0,"end_ms":30000,"shape":"9:16","title":"a"},"tries":0}]"#;
        let jobs: Vec<Job> = serde_json::from_str(old).unwrap();
        assert_eq!(jobs[0].request, req(r"C:\v\a.mp4", "a"));
        let framed =
            Request { follow: true, facecam: Some(Facecam { x: 0.7, y: 0.0, w: 0.3, h: 0.3 }), ..req("b", "b") };
        let back: Request = serde_json::from_str(&serde_json::to_string(&framed).unwrap()).unwrap();
        assert_eq!(back, framed, "the crop choice travels through the jobs file");
    }

    #[test]
    fn a_videos_game_is_its_folder_or_its_name_before_the_time_stamp() {
        let clips = Path::new(r"C:\Users\A\Videos\Backsight");
        let g = |p: &str| game_of(Path::new(p), clips);
        assert_eq!(g(r"C:\Users\A\Videos\Backsight\Valorant\Backsight 2026-11-21 20.15.03.mp4"), "Valorant");
        assert_eq!(g(r"C:\Users\A\Videos\Backsight\Valorant 2026-11-21 20.15.03.mkv"), "Valorant");
        assert_eq!(g(r"C:\Users\A\Videos\Backsight\Valorant 2026-11-21 20.15.03 (2).mp4"), "Valorant");
        assert_eq!(g(r"C:\Users\A\Videos\Backsight\Shorts\Big play (short).mp4"), "Big play (short)");
        assert_eq!(g(r"D:\Phone\holiday.mp4"), "holiday", "anything else: its own name");
        assert_eq!(g(r"D:\Elsewhere\World of Warcraft 2026-01-02 03.04.05.mp4"), "World of Warcraft");
    }

    #[test]
    fn webcam_boxes_are_remembered_per_game() {
        let _ = fs::remove_file(facecams_path().unwrap());
        let cam = Facecam { x: 0.75, y: 0.7, w: 0.25, h: 0.3 };
        assert_eq!(facecam_of("Valorant"), None);
        remember_facecam("Valorant", Some(cam)).unwrap();
        remember_facecam("Dota 2", Some(Facecam { x: 0.0, ..cam })).unwrap();
        assert_eq!(facecam_of("valorant"), Some(cam), "case doesn't matter");
        assert!(remember_facecam("Valorant", Some(Facecam { w: 0.0, ..cam })).is_err(), "not a box");
        assert!(remember_facecam("Valorant", Some(Facecam { x: f64::NAN, ..cam })).is_err());
        remember_facecam("VALORANT", None).unwrap();
        assert_eq!(facecam_of("Valorant"), None, "forgotten");
        assert_eq!(facecam_of("Dota 2").map(|f| f.x), Some(0.0), "the other game keeps its box");
        // A file that can't be read as boxes is set aside, never written over.
        let path = facecams_path().unwrap();
        fs::write(&path, b"{ not json").unwrap();
        remember_facecam("Valorant", Some(cam)).unwrap();
        let aside = path.with_extension("json.damaged");
        assert_eq!(fs::read(&aside).unwrap(), b"{ not json");
        assert_eq!(facecam_of("Valorant"), Some(cam));
        let _ = (fs::remove_file(&path), fs::remove_file(&aside));
    }

    #[test]
    fn titles_lose_what_windows_refuses_in_a_name() {
        assert_eq!(safe_title(r#"a\b/c:d*e?f"g<h>i|j"#), "abcdefghij");
        assert_eq!(safe_title("one\ttwo\nthree\u{7}"), "one two three", "control characters");
        assert_eq!(safe_title("clutch 🔥🔥 win 👍🏽"), "clutch win", "emoji and skin tones");
        assert_eq!(safe_title("flag 🇫🇷 and 1️⃣ ❤️"), "flag and 1", "flags, keycaps, emoji styles");
        assert_eq!(safe_title("ri\u{202E}ght\u{200B}word"), "rightword", "direction and zero-width marks");
        assert_eq!(safe_title("  ..dots and spaces.. "), "dots and spaces");
        assert_eq!(safe_title("a    lot   of space"), "a lot of space");
        assert_eq!(safe_title("Überraschung, ça marche — 勝った"), "Überraschung, ça marche — 勝った", "letters stay");
    }

    #[test]
    fn reserved_and_empty_titles_get_a_name() {
        for name in ["CON", "con", "PRN", "AUX", "NUL", "COM1", "com9", "LPT1", "LPT9", "COM0", "lpt0", "COM¹", "LPT³"]
        {
            let t = safe_title(name);
            assert_ne!(t.to_ascii_uppercase(), name.to_ascii_uppercase(), "{name}");
            assert!(t.starts_with(name), "{name} keeps its text: {t}");
        }
        assert_eq!(safe_title("COM10"), "COM10");
        assert_eq!(safe_title("NUL.final"), "NUL short.final", "the device name before a dot");
        assert_eq!(safe_title("Con. Air"), "Con short. Air");
        assert_eq!(part("PART C:\\v\\a (short).mp4.part\r"), Some(PathBuf::from(r"C:\v\a (short).mp4.part")));
        assert_eq!(part(r"PART C:\v\a.mp4"), None, "only a .part file is ever deleted");
        assert_eq!(part("PROGRESS 5"), None);
        assert_eq!(safe_title("CONSOLE"), "CONSOLE");
        for empty in ["", "   ", "...", "🔥", "???", "\u{200B}"] {
            assert_eq!(safe_title(empty), "Short", "{empty:?}");
        }
    }

    #[test]
    fn shorts_go_next_to_clips_and_outside_files_into_shorts() {
        let folder = Path::new(r"C:\Users\A\Videos\Backsight");
        let p = |src: &str| output_path(&req(src, "Big play"), folder);
        assert_eq!(p(r"C:\Users\A\Videos\Backsight\Game 1.mp4"), folder.join("Big play (short).mp4"));
        assert_eq!(
            p(r"c:\users\a\videos\backsight\Valorant\Game 1.mkv"),
            Path::new(r"c:\users\a\videos\backsight\Valorant\Big play (short).mp4"),
            "in a game folder, whatever the case"
        );
        assert_eq!(p(r"D:\Phone\clip.mp4"), folder.join("Shorts").join("Big play (short).mp4"));
        assert_eq!(p(r"C:\Users\A\Videos\Backsight 2\clip.mp4"), folder.join("Shorts").join("Big play (short).mp4"));
        assert_eq!(output_path(&req(r"D:\x.mp4", "a:b"), folder), folder.join("Shorts").join("ab (short).mp4"));
    }

    #[test]
    fn long_titles_are_shortened_to_keep_the_path_under_240() {
        let folder = Path::new(r"C:\Users\A\Videos\Backsight");
        for title in ["x".repeat(500), "勝".repeat(300), "a ".repeat(200), format!("{}.", "b".repeat(300))] {
            let p = output_path(&req(r"C:\Users\A\Videos\Backsight\c.mp4", &title), folder);
            let len = wide_len(p.as_os_str());
            assert!(len + NUMBER_ROOM <= MAX_PATH, "{len} characters");
            assert!(len + NUMBER_ROOM > MAX_PATH - 2, "as much of the title as fits: {len}");
            let stem = p.file_stem().unwrap().to_string_lossy().into_owned();
            assert!(stem.ends_with(" (short)") && !stem.contains(". (short)") && !stem.contains("  "), "{stem}");
        }
    }

    #[test]
    fn progress_and_the_answer_are_read_back() {
        assert_eq!(progress("PROGRESS 0"), Some(0));
        assert_eq!(progress("PROGRESS 42\r"), Some(42));
        assert_eq!(progress("PROGRESS 100"), Some(100));
        assert_eq!(progress("PROGRESS 101"), None);
        assert_eq!(progress("PROGRESS x"), None);
        assert_eq!(progress("MADE C:\\a.mp4"), None);
        let out = "PROGRESS 10\nPROGRESS 99\nPROGRESS 100\nMADE C:\\Videos\\Big play (short).mp4\r\n";
        assert_eq!(answer(out), Some(Ok(PathBuf::from(r"C:\Videos\Big play (short).mp4"))));
        assert_eq!(
            answer("PROGRESS 3\nFAILED This file's sound is MP3, which Backsight can't read yet.\n"),
            Some(Err("This file's sound is MP3, which Backsight can't read yet.".into()))
        );
        assert_eq!(answer("PROGRESS 50\n"), None, "killed: no answer");
        let out = format!("PROGRESS 100\n{NOTE}{X264_NOTE}\r\nMADE C:\\a (short).mp4\n");
        assert_eq!(out.lines().find_map(note).as_deref(), Some(X264_NOTE));
        assert_eq!(answer(&out), Some(Ok(PathBuf::from(r"C:\a (short).mp4"))), "a note isn't the answer");
        assert_eq!(note("PROGRESS 5"), None);
        assert_eq!(answer(""), None);
    }

    #[test]
    fn shorts_are_known_by_their_name() {
        for yes in [r"C:\v\Big play (short).mp4", r"C:\v\Big play (short) (2).mp4", r"C:\v\x (Short) (13).MP4"] {
            assert!(is_short(Path::new(yes)), "{yes}");
        }
        for no in [
            r"C:\v\Big play.mp4",
            r"C:\v\Big play (short).mkv",
            r"C:\v\Big play (vertical).mp4",
            r"C:\v\(short).mp4",
            r"C:\v\Big play (short) (x).mp4",
            r"C:\v\Big play (short).mp4.part",
        ] {
            assert!(!is_short(Path::new(no)), "{no}");
        }
    }

    // The request is one argument; quoting it for Windows' command line is the standard library's job.
    #[test]
    fn the_request_travels_as_one_json_argument() {
        let r = Request { title: r#"he said "go\" \\ now"#.into(), ..req(r"C:\v\a b.mp4", "") };
        let c = command(Path::new(r"C:\Backsight\backsight.exe"), &r);
        let args: Vec<_> = c.get_args().map(|a| a.to_string_lossy().into_owned()).collect();
        assert_eq!(args[0], CHILD_FLAG);
        assert_eq!(serde_json::from_str::<Request>(&args[1]).unwrap(), r);
        let long = Request { title: "x".repeat(10_000), ..r };
        let c = command(Path::new("b.exe"), &long);
        assert!(c.get_args().nth(1).unwrap().len() < 1_000, "a huge title is cut");
        let long = Request { description: Some("y".repeat(20_000)), ..long };
        let c = command(Path::new("b.exe"), &long);
        assert!(c.get_args().nth(1).unwrap().len() < 6_000, "and a huge description");
    }

    #[test]
    fn shorts_not_made_are_picked_up_after_a_restart_and_given_up_after_two_crashes() {
        let d = std::env::temp_dir().join(format!("backsight-shorts-pickup-{}", std::process::id()));
        fs::create_dir_all(&d).unwrap();
        let video = d.join("game.mp4");
        fs::write(&video, b"x").unwrap();
        let v = video.to_str().unwrap();
        let (a, b, c) = (req(v, "a"), req(v, "b"), req(v, "c"));
        let gone = req(d.join("gone.mp4").to_str().unwrap(), "gone");
        let _ = fs::remove_file(jobs_path().unwrap());
        note_asked(&[a.clone(), b.clone(), c.clone(), gone.clone()]);
        note_asked(std::slice::from_ref(&a));
        let part = d.join("b (short).mp4.part");
        fs::write(&part, b"half").unwrap();
        note_started(&b, true);
        note_part(&b, &part);
        note_started(&c, true);
        note_started(&c, false); // put back while recording, or quit
        note_done(&a);
        assert_eq!(
            pickup(),
            (vec![b.clone(), c.clone()], vec![]),
            "a crash during b: tried again; the gone video dropped"
        );
        assert!(!part.exists(), "its half-written file is deleted");
        // Made, then Backsight ended before taking it off the record: not made again.
        let made = d.join("c (short).mp4");
        fs::write(&made, b"done").unwrap();
        note_part(&c, &d.join("c (short).mp4.part"));
        let (resume, _) = pickup();
        assert!(!resume.contains(&c), "{resume:?}");
        note_asked(std::slice::from_ref(&c));
        note_started(&b, true); // and Backsight ends again while b is being made
        assert_eq!(pickup(), (vec![c.clone()], vec![b.clone()]), "twice in a row: given up");
        assert_eq!(pickup(), (vec![c.clone()], vec![]), "c waits until it's made");
        note_cancelled(&video);
        assert_eq!(pickup(), (vec![], vec![]));
        let _ = fs::remove_dir_all(&d);
    }

    #[test]
    fn a_short_needs_room_for_its_largest_size() {
        assert_eq!(room_for(0), 50_000_000);
        assert_eq!(room_for(180_000), 635_000_000, "3 minutes at the cap");
    }

    fn said(times: &[(u64, u64)]) -> Vec<Segment> {
        times
            .iter()
            .map(|&(start_ms, end_ms)| Segment { start_ms, end_ms, text: "words here".into(), no_speech: 0.0 })
            .collect()
    }

    #[test]
    fn edges_that_cut_a_sentence_take_it_in_or_leave_it_out() {
        let s = said(&[(9_000, 12_000), (20_000, 21_000), (39_000, 42_000)]);
        assert_eq!(snap(&s, (10_000, 40_000)), (9_000, 42_000), "both sentences taken in whole");
        assert_eq!(snap(&s, (15_000, 45_000)), (15_000, 45_000), "nothing cut: unchanged");
        assert_eq!(snap(&s, (12_000, 39_000)), (12_000, 39_000), "edges at a sentence's end or start cut nothing");
        let long = said(&[(1_000, 9_000), (38_000, 46_000)]);
        assert_eq!(snap(&long, (6_000, 40_000)), (9_000, 38_000), "too far to take in: left out");
        assert_eq!(snap(&long, (4_500, 42_500)), (4_500, 42_500), "too far both ways: unchanged");
        let at_limit = said(&[(1_000, 3_000), (180_500, 182_000)]);
        assert_eq!(snap(&at_limit, (2_000, 181_000)), (1_000, 180_500), "never longer than 3 minutes");
        assert_eq!(snap(&[], (5, 10)), (5, 10));
        let ends_late = said(&[(6_000, 10_900)]);
        assert_eq!(snap(&ends_late, (10_000, 11_000)), (10_000, 11_000), "start moved forward: never under 1 s");
        let starts_early = said(&[(10_100, 15_000)]);
        assert_eq!(snap(&starts_early, (10_000, 11_000)), (10_000, 11_000), "end moved back: never under 1 s");
        let half = said(&[(0, 12_000), (14_000, 30_000)]);
        assert_eq!(snap(&half, (10_000, 16_000)), (12_000, 16_000), "the second trim would leave under half");
        assert_eq!(snap(&said(&[(0, 11_000)]), (10_000, 16_000)), (11_000, 16_000), "a small trim still snaps");
        assert_eq!(snap(&said(&[(1_000, 3_000)]), (2_000, 181_500)), (3_000, 181_500), "taking it in passes 3 min");
        assert_eq!(snap(&said(&[(129_000, 131_000)]), (100_000, 130_000)), (100_000, 131_000), "taken in, late start");
    }

    #[test]
    fn captions_are_timed_from_the_shorts_start() {
        let w =
            |start_ms: u64, text: &str| Segment { start_ms, end_ms: start_ms + 300, text: text.into(), no_speech: 0.0 };
        let s = vec![
            w(9_700, "said"),
            w(10_000, "first"),
            w(10_300, "words."),
            w(39_500, "last"),
            w(40_000, "ending"),
            w(40_100, "after"),
        ];
        let c = short_cues(&s, (10_000, 40_000));
        let text: Vec<&str> = c.iter().map(|c| c.text.as_str()).collect();
        assert_eq!(text, ["first words.", "last"], "words said before or after the short never show");
        assert_eq!((c[0].start_us, c[0].end_us), (0, 900_000), "from the start, a moment past the last word");
        assert_eq!((c[1].start_us, c[1].end_us), (29_380_000, 30_000_000), "a moment early, cut at the end");
        // Each word's time (a moment early, never before the short) and place in the text.
        assert_eq!(c[0].words, vec![(0, 0..5), (180_000, 6..12)]);
        assert_eq!(c[1].words, vec![(29_380_000, 0..4)]);
        // A "word" holding a space: two places, one time, so no word is lit.
        assert!(short_cues(&[w(10_000, "ice cream")], (10_000, 40_000))[0].words.is_empty());
    }

    #[test]
    fn bad_ranges_are_refused_before_anything_starts() {
        let mut r = req(r"C:\nowhere\a.mp4", "t");
        r.end_ms = 0;
        assert!(make(&r, &mut |_| {}).unwrap_err().contains("ends before it starts"));
        r.end_ms = LONGEST_MS + 1;
        assert!(make(&r, &mut |_| {}).unwrap_err().contains("at most 3 minutes"));
        r.end_ms = 1_000;
        assert!(make(&r, &mut |_| {}).unwrap_err().contains("can't find"));
    }
}
