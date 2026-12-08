//! Finding highlights (ADR 0018): one search at a time, each in its own low-priority process
//! (`backsight_engine::highlights`), waiting while Backsight records or the PC falls behind, and
//! what each search found for the Library and Home. A recording split into parts is searched as
//! one: the queue holds its first part, and every part gets the status. Also the one-heavy-job
//! turn that finding, shorts and vertical clips share.

use backsight_config::{Action, Settings};
use backsight_engine::highlights::{self, Found, Helping, Live};
use serde::Serialize;
use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::Child;
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
use std::sync::{Condvar, Mutex, MutexGuard, PoisonError, TryLockError};
use std::time::Duration;
use tauri::{AppHandle, Emitter, Manager};

/// What the Library and Home show for one file.
#[derive(Debug, Clone, Serialize)]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum Status {
    Waiting,
    /// `progress`: 0-100, `None` until the search says; `live`: what it is doing.
    Finding {
        progress: Option<u8>,
        live: Option<Live>,
    },
    Failed {
        message: String,
    },
    Found {
        found: Found,
        seen: bool,
    },
}

#[derive(Default)]
struct State {
    /// The recordings waiting, each by its first part.
    waiting: VecDeque<PathBuf>,
    /// The recording being searched (its first part) and its process (taken by Cancel to kill it).
    running: Option<(PathBuf, Option<Child>)>,
    statuses: BTreeMap<PathBuf, Status>,
    /// Waiting files the user asked the AI helper about from the sheet: `Words` reads what was said
    /// (an online helper then shows how much it would get), `Any` asks any helper.
    asked: BTreeMap<PathBuf, Helping>,
    /// Waiting files found by themselves after a recording: never an online helper (ADR 0020).
    automatic: BTreeSet<PathBuf>,
}

static STATE: Mutex<State> = Mutex::new(State {
    waiting: VecDeque::new(),
    running: None,
    statuses: BTreeMap::new(),
    asked: BTreeMap::new(),
    automatic: BTreeSet::new(),
});
static WAKE: Condvar = Condvar::new();
/// One heavy job at a time, finding highlights, making a short or a vertical clip (decision 11):
/// each holds it while it runs. Finding and shorts take it with [`take_turn`], vertical clips with
/// [`vertical_turn`]. Never taken while holding a runner's own lock.
static TURN: Mutex<()> = Mutex::new(());

/// Vertical clips go first: while one waits, finding and shorts don't start, and a search lets it
/// run between two of its steps.
struct Turns {
    /// Vertical clips waiting for the turn or being made.
    verticals: usize,
    /// The running search waits between two steps (for a vertical clip or a clip's captions).
    paused: bool,
    /// A vertical clip runs on the waiting search's turn: it is the heavy job running then, so no
    /// other vertical clip borrows or takes the turn until it is done.
    borrowed: bool,
}

static TURNS: Mutex<Turns> = Mutex::new(Turns { verticals: 0, paused: false, borrowed: false });

fn turns() -> MutexGuard<'static, Turns> {
    TURNS.lock().unwrap_or_else(PoisonError::into_inner)
}

/// The turn for finding highlights or making a short, unless a vertical clip waits or another job
/// has it.
pub fn take_turn() -> Option<MutexGuard<'static, ()>> {
    let t = turns();
    if t.verticals > 0 {
        return None;
    }
    TURN.try_lock().ok()
}

/// A vertical clip's turn, until dropped: the turn itself, or the waiting search's (`borrowed`).
pub struct VerticalTurn {
    #[allow(dead_code)]
    turn: Option<MutexGuard<'static, ()>>,
    borrowed: bool,
}

impl Drop for VerticalTurn {
    fn drop(&mut self) {
        let mut t = turns();
        t.verticals -= 1;
        if self.borrowed {
            t.borrowed = false;
        }
    }
}

/// Waits for a vertical clip's turn: when nothing else runs, or the running search waits between
/// two steps (it goes on once no vertical clip is left), or `quitting` (the job then stops itself).
/// One vertical clip at a time either way.
// shortcut: a short being made, or a search's sound reading or AI question, isn't interrupted, so a
// vertical clip waits for it; upgrade to pausing those too if users find vertical clips slow.
pub fn vertical_turn(quitting: impl Fn() -> bool) -> VerticalTurn {
    turns().verticals += 1;
    loop {
        {
            let mut t = turns();
            if !t.borrowed {
                let held = |turn| VerticalTurn { turn: Some(turn), borrowed: false };
                match TURN.try_lock() {
                    Ok(turn) => return held(turn),
                    Err(TryLockError::Poisoned(turn)) => return held(turn.into_inner()),
                    Err(TryLockError::WouldBlock) if t.paused => {
                        t.borrowed = true;
                        return VerticalTurn { turn: None, borrowed: true };
                    }
                    Err(TryLockError::WouldBlock) => {}
                }
            }
        }
        if quitting() {
            return VerticalTurn { turn: None, borrowed: false };
        }
        std::thread::sleep(Duration::from_millis(200));
    }
}

/// Between two steps of the search of `head`: waits while a vertical clip runs or a saved clip
/// waits for its captions (they go first, decisions 2 and 11), or until the search is stopped.
/// The time waited goes into `paused_ms`, which the time limit leaves out.
fn wait_between(head: &Path, paused_ms: &AtomicU64) {
    const STEP: Duration = Duration::from_millis(500);
    loop {
        {
            let mut t = turns();
            t.paused = t.verticals > 0 || crate::captions::busy();
            if !t.paused {
                return;
            }
        }
        let alive = match state().running.as_mut() {
            Some((p, Some(child))) => same(p, head) && child.try_wait().ok().flatten().is_none(),
            _ => false,
        };
        if !alive {
            return;
        }
        std::thread::sleep(STEP);
        paused_ms.fetch_add(STEP.as_millis() as u64, Relaxed);
    }
}

/// One recording, whichever of its files names it (a part's MKV or its MP4 copy).
fn same(a: &Path, b: &Path) -> bool {
    highlights::same_video(a, b)
}

/// What the search process says while it works.
#[derive(Debug, PartialEq)]
enum Said {
    Progress(u8),
    Live(Live),
}

/// Reads the search process's lines to its end, damaged text and all: each progress and live line
/// to `progress`, each log line to Backsight's log, each [`highlights::asks_next`] answered with a
/// line on `stdin` once `between` returns. Returns everything else it printed.
fn read_child(
    stdout: impl std::io::Read,
    mut stdin: impl Write,
    mut progress: impl FnMut(Said),
    between: impl Fn(),
) -> String {
    let (mut reader, mut bytes, mut out) = (BufReader::new(stdout), Vec::new(), String::new());
    loop {
        bytes.clear();
        if !matches!(reader.read_until(b'\n', &mut bytes), Ok(n) if n > 0) {
            return out;
        }
        let text = String::from_utf8_lossy(&bytes);
        let line = text.trim_end_matches(['\r', '\n']);
        if let Some(p) = highlights::progress(line) {
            progress(Said::Progress(p));
        } else if let Some(live) = highlights::live(line) {
            progress(Said::Live(live));
            continue;
        } else if let Some(text) = highlights::log_line(line) {
            tracing::info!("{text}");
            continue;
        } else if highlights::asks_next(line) {
            between();
            let _ = writeln!(stdin);
        }
        out.push_str(line);
        out.push('\n');
    }
}

fn state() -> MutexGuard<'static, State> {
    STATE.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Sets the status of every part of one recording.
fn set_all(s: &mut State, parts: &[PathBuf], status: &Status) {
    for p in parts {
        put(s, p, status.clone());
    }
}

/// Sets `path`'s status, replacing one kept under its other format, so each file has one.
fn put(s: &mut State, path: &Path, status: Status) {
    s.statuses.retain(|p, _| !same(p, path));
    s.statuses.insert(path.to_path_buf(), status);
}

/// The status of `path` or its other format.
fn status_of<'a>(s: &'a mut State, path: &Path) -> Option<&'a mut Status> {
    s.statuses.iter_mut().find(|(p, _)| same(p, path)).map(|(_, status)| status)
}

fn changed(app: &AppHandle) {
    let _ = app.emit("highlights-changed", ());
}

/// The length asked for, in ms, within `limits.shortLength`.
fn length_ms(settings: &Settings) -> u64 {
    let (least, most) = backsight_ai::answer::short_length_s();
    u64::from(settings.shorts.length_s).clamp(least, most) * 1000
}

/// Starts the runner, once, at app start, after dropping results of files that are gone; the
/// recordings left on the to-do list when Backsight last ended wait again.
pub fn start(app: &AppHandle) {
    let exe = match std::env::current_exe() {
        Ok(exe) => exe,
        Err(e) => return tracing::warn!("finding highlights is off: Backsight can't find its own program file: {e}"),
    };
    let app = app.clone();
    std::thread::spawn(move || {
        highlights::tidy();
        pick_up(&app);
        loop {
            let path = {
                let mut s = state();
                while s.waiting.is_empty() {
                    s = WAKE.wait(s).unwrap_or_else(PoisonError::into_inner);
                }
                s.waiting.front().cloned().expect("not empty")
            };
            if busy(&app) {
                std::thread::sleep(Duration::from_secs(5));
                continue;
            }
            let Some(_turn) = take_turn() else {
                std::thread::sleep(Duration::from_secs(1));
                continue;
            };
            run(&app, &exe, &path);
            turns().paused = false;
        }
    });
}

/// Queues the recordings left on the to-do list (decision 4). One is taken off only when the
/// setting was turned off since, it was found already, or it is truly gone (its folder is there
/// but it isn't); with settings that can't be read, or a drive not there yet, it stays for later.
fn pick_up(app: &AppHandle) {
    let Ok(settings) = Settings::load() else { return };
    for file in highlights::todo() {
        let path = mp4_or(&file);
        let gone = !path.is_file() && path.parent().is_some_and(Path::is_dir);
        if !settings.shorts.after_recording || gone || path.is_file() && !queue(&path, length_ms(&settings), None, true)
        {
            highlights::todo_done(&file);
        }
    }
    changed(app);
}

/// A recording's MP4 copy when there is one (it is what the Library shows), else itself.
fn mp4_or(file: &Path) -> PathBuf {
    let mp4 = file.with_extension("mp4");
    if mp4.is_file() { mp4 } else { file.to_path_buf() }
}

/// Recording, or the PC is falling behind: a search now could make a game or recording stutter
/// and set off the automatic lighter setting.
fn busy(app: &AppHandle) -> bool {
    let engine = app.state::<crate::Engine>();
    engine.quitting.load(Relaxed) || engine.recording.load(Relaxed) || crate::setup::overload_status().is_some()
}

/// The longest one search may take: far more than a long recording needs (about 8 s per 20
/// minutes), so only a stuck one is stopped and the searches after it still run.
const LIMIT: Duration = Duration::from_secs(30 * 60);
/// With the AI helper: reading what was said in hours of video, and a model on a CPU, take long.
const LIMIT_HELPED: Duration = Duration::from_secs(4 * 60 * 60);

/// How far the AI helper may go for `path` (ADR 0020): not at all when it's off; after a
/// recording only a helper on this PC or the home network (an online one is never asked, nor are
/// the words read for it); after Ask, any.
fn helping(settings: &Settings, path: &Path) -> Helping {
    let Some(provider) = backsight_ai::provider(&settings.shorts.ai_provider) else { return Helping::No };
    // Only a keyless service at a home address, never a cloud model, keeps the words here.
    let local = backsight_ai::runs_here(&provider, &settings.shorts.ai_address, &settings.shorts.ai_model);
    let s = state();
    if let Some((_, h)) = s.asked.iter().find(|(p, _)| same(p, path)) {
        *h
    } else if s.automatic.iter().any(|p| same(p, path)) && !local {
        Helping::No
    } else {
        Helping::Words
    }
}

/// Searches the recording whose first part is `path`, with all its parts.
fn run(app: &AppHandle, exe: &Path, path: &Path) {
    let settings = Settings::load().unwrap_or_default();
    let length = length_ms(&settings);
    let helping = helping(&settings, path);
    let limit = if helping == Helping::No { LIMIT } else { LIMIT_HELPED };
    let parts = highlights::parts_of(path);
    // shortcut: fixed when the search starts; a press during an automatic search keeps its few
    // threads, rare (the dialog shows its progress then), pass it on stdin if it matters.
    let waited_for = !state().automatic.iter().any(|p| same(p, path));
    let mut child = match highlights::spawn(exe, &parts, length, helping, waited_for) {
        Ok(c) => c,
        Err(e) => {
            tracing::warn!("couldn't start the highlights search: {e}");
            return finish(
                app,
                path,
                &parts,
                Err("Backsight couldn't start finding highlights. Restart Backsight and try again.".into()),
            );
        }
    };
    let stdout = child.stdout.take().expect("piped");
    let stdin = child.stdin.take().expect("piped");
    {
        let mut s = state();
        // Cancelled between taking it and starting, or quitting began (`stop` saw nothing to kill).
        if !s.waiting.front().is_some_and(|p| same(p, path)) || app.state::<crate::Engine>().quitting.load(Relaxed) {
            let _ = child.kill();
            let _ = child.wait();
            return;
        }
        s.waiting.pop_front();
        s.running = Some((path.to_path_buf(), Some(child)));
        set_all(&mut s, &parts, &Status::Finding { progress: None, live: None });
    }
    changed(app);
    // Watches for a recording starting, the PC falling behind or quitting (the search then stops and
    // waits its turn again), and for a search that is stuck. `true` when it stopped a stuck one.
    // shortcut: the overload warning that stops a search has already scheduled the lighter setting,
    // upgrade to pausing the overload count while a search runs if searches are seen to cause it.
    let watch_app = app.clone();
    let (watched, watched_parts) = (path.to_path_buf(), parts.clone());
    let started = std::time::Instant::now();
    // Time spent letting vertical clips and captions go first doesn't count toward the limit.
    let paused_ms = std::sync::Arc::new(AtomicU64::new(0));
    let paused = paused_ms.clone();
    let watcher = std::thread::spawn(move || {
        loop {
            std::thread::sleep(Duration::from_millis(500));
            let mut s = state();
            let Some((p, Some(child))) = s.running.as_mut() else { return false };
            if p != &watched || child.try_wait().ok().flatten().is_some() {
                return false;
            }
            let stuck = started.elapsed().saturating_sub(Duration::from_millis(paused.load(Relaxed))) > limit;
            if stuck || busy(&watch_app) {
                let _ = child.kill();
                if !stuck {
                    s.waiting.push_front(watched.clone());
                    set_all(&mut s, &watched_parts, &Status::Waiting);
                }
                return stuck;
            }
        }
    });
    let (mut shown, mut live) = (None, None);
    let progress = |said| {
        match said {
            Said::Progress(p) if shown != Some(p) => shown = Some(p),
            Said::Live(l) if live.as_ref() != Some(&l) => live = Some(l),
            _ => return,
        }
        let mut s = state();
        // Not over Waiting (stopped meanwhile) or a cancel.
        if matches!(status_of(&mut s, path), Some(Status::Finding { .. })) {
            set_all(&mut s, &parts, &Status::Finding { progress: shown, live: live.clone() });
            drop(s);
            changed(app);
        }
    };
    let out = read_child(stdout, stdin, progress, || wait_between(path, &paused_ms));
    let stuck = watcher.join().unwrap_or(false);
    let child = {
        let mut s = state();
        match s.running.take() {
            Some((p, c)) if p == path => c,
            other => {
                s.running = other;
                None
            }
        }
    };
    if let Some(mut c) = child {
        let _ = c.wait();
    }
    let put_back = state().waiting.front().is_some_and(|p| same(p, path));
    let cancelled = status_of(&mut state(), path).is_none();
    match highlights::answer(&out) {
        // Cancel wins, also over an answer printed just before it.
        _ if cancelled => changed(app),
        // Also Backsight's own picks from a search stopped while it asked the AI helper (a
        // recording starting, the time limit): the helper isn't asked again by itself.
        Some(answer) => {
            if stuck || put_back {
                tracing::info!("highlights of {}: stopped while asking the helper, own picks kept", path.display());
            }
            finish(app, path, &parts, answer)
        }
        None if stuck => {
            tracing::warn!("highlights of {} took over {limit:?}: stopped", path.display());
            let message = "Finding highlights in this file took too long, so Backsight stopped it.";
            finish(app, path, &parts, Err(message.into()))
        }
        // Killed by a recording starting (put back) or by quitting.
        None if put_back || app.state::<crate::Engine>().quitting.load(Relaxed) => changed(app),
        None => finish(app, path, &parts, Err("Finding highlights stopped unexpectedly. Try again.".into())),
    }
}

/// Ends the search of the recording whose first part is `path`: each part's result kept and shown,
/// and the user told.
fn finish(app: &AppHandle, path: &Path, parts: &[PathBuf], answer: Result<Vec<Found>, String>) {
    {
        let mut s = state();
        s.waiting.retain(|p| !same(p, path));
        s.asked.retain(|p, _| !same(p, path));
        s.automatic.retain(|p| !same(p, path));
    }
    highlights::todo_done(path);
    let name = path.file_stem().unwrap_or_default().to_string_lossy().into_owned();
    let (title, body, statuses) = match answer {
        Ok(founds) => {
            founds.iter().for_each(highlights::keep);
            let n = founds.iter().map(|f| f.moments.len()).sum::<usize>();
            let (title, body) = match n {
                0 => {
                    let key = Settings::load()
                        .ok()
                        .and_then(|s| s.hotkeys.get(&Action::AddMarker).cloned())
                        .filter(|k| !k.is_empty());
                    let press = key.map_or("Add a marker".into(), |k| format!("Press {k}"));
                    (
                        "No highlights found",
                        format!("No big moments found in \"{name}\". {press} at great moments next time."),
                    )
                }
                1 => ("Found 1 highlight", format!("In \"{name}\". Pick it in the Library.")),
                n => ("Highlights found", format!("Found {n} highlights in \"{name}\". Pick them in the Library.")),
            };
            let statuses = founds
                .into_iter()
                .map(|found| {
                    let seen = found.moments.is_empty();
                    (found.source.clone(), Status::Found { found, seen })
                })
                .collect();
            (title, body, statuses)
        }
        Err(message) => {
            tracing::warn!("highlights of {} failed: {message}", path.display());
            let failed = Status::Failed { message: message.clone() };
            ("Couldn't find highlights", message, parts.iter().map(|p| (p.clone(), failed.clone())).collect::<Vec<_>>())
        }
    };
    {
        let mut s = state();
        statuses.into_iter().for_each(|(p, status)| put(&mut s, &p, status));
    }
    changed(app);
    crate::notify(app, title, &body);
}

/// Queues the recording `path` belongs to (a recording just finished, or a press of Find
/// highlights), all its parts as one. `false` when it was already found: its statuses are then
/// `Found`. `ask`: the user pressed Ask in the sheet (found again, with the AI helper as far as it
/// says).
fn queue(path: &Path, length: u64, ask: Option<Helping>, automatic: bool) -> bool {
    let parts = highlights::parts_of(path);
    let head = parts.first().map_or(path, PathBuf::as_path);
    let mut s = state();
    // A press of Find highlights or Ask lifts the after-recording limits.
    if !automatic {
        s.automatic.retain(|p| !same(p, head));
    }
    if let Some(h) = ask {
        s.asked.retain(|p, _| !same(p, head));
        s.asked.insert(head.to_path_buf(), h);
    } else if let Some(founds) = parts.iter().map(|p| highlights::kept(p, length)).collect::<Option<Vec<_>>>() {
        for found in founds {
            let source = found.source.clone();
            put(&mut s, &source, Status::Found { found, seen: false });
        }
        return false;
    }
    // A cancelled search still ending has no status: a new press queues it again.
    let running = s.running.as_ref().is_some_and(|(p, _)| same(p, head)) && status_of(&mut s, head).is_some();
    if !running && !s.waiting.iter().any(|p| same(p, head)) {
        // Under the same lock as the queueing, so the runner never sees it waiting without this.
        if automatic {
            s.automatic.insert(head.to_path_buf());
        }
        s.waiting.push_back(head.to_path_buf());
        set_all(&mut s, &parts, &Status::Waiting);
        WAKE.notify_one();
    }
    true
}

/// A recording just finished as the files `saved` (its parts, in order): when the setting is on,
/// it goes on the to-do list, so quitting before its search (or its MP4 copy) is done doesn't lose
/// it. Called before the MP4 copy is made, also when quitting.
pub fn will_find(saved: &[PathBuf]) {
    if let Some(first) = saved.first()
        && Settings::load().is_ok_and(|s| s.shorts.after_recording)
    {
        highlights::todo_add(first);
    }
}

/// After a recording: finds highlights in it, all its parts as one, when the setting is on.
/// Called once its MP4 copies are made, so they are searched (the MKV and its copy share one
/// result).
pub fn after_recording(app: &AppHandle, saved: &[PathBuf]) {
    let Ok(settings) = Settings::load() else { return };
    let Some(first) = saved.first().filter(|_| settings.shorts.after_recording) else { return };
    if !queue(&mp4_or(first), length_ms(&settings), None, true) {
        highlights::todo_done(first);
    }
    changed(app);
}

/// Finds highlights in `path`, in the background; the page follows `highlights-changed`. `ask`
/// (the sheet's Ask buttons): `"words"` finds them again reading what was said, so the sheet can
/// show how much an online helper would get; `"any"` then asks it.
#[tauri::command]
pub fn find_highlights(app: AppHandle, path: String, ask: Option<String>) -> Result<(), String> {
    let path = PathBuf::from(path);
    backsight_engine::library::picked_file(&path)?;
    let settings = Settings::load().map_err(|e| format!("Backsight couldn't read your settings: {e}"))?;
    let ask = match ask.as_deref() {
        None => None,
        Some("words") => Some(Helping::Words),
        Some("any") => Some(Helping::Any),
        Some(_) => return Err("Backsight didn't understand that request. Restart Backsight and try again.".into()),
    };
    queue(&path, length_ms(&settings), ask, false);
    changed(&app);
    Ok(())
}

/// Where finding stands for `path`, or what an earlier search found. Reading a result counts as
/// seeing it: Home's card then goes away.
#[tauri::command]
pub fn highlights_for(app: AppHandle, path: String) -> Option<Status> {
    let path = PathBuf::from(path);
    let length = length_ms(&Settings::load().unwrap_or_default());
    let mut s = state();
    // Found for another length: searched again when asked.
    if matches!(status_of(&mut s, &path), Some(Status::Found { found, .. }) if found.length_ms != length) {
        s.statuses.retain(|p, _| !same(p, &path));
    }
    if let Some(status) = status_of(&mut s, &path) {
        let answer = status.clone();
        if let Status::Found { seen: seen @ false, .. } = status {
            *seen = true;
            drop(s);
            changed(&app); // the "ready" cards go
        }
        return Some(answer);
    }
    drop(s);
    highlights::kept(&path, length).map(|found| Status::Found { found, seen: true })
}

/// A file whose highlights are found and not yet looked at.
#[derive(Serialize)]
pub struct Ready {
    path: PathBuf,
    count: usize,
}

/// The files for the "N highlights ready" cards.
#[tauri::command]
pub fn highlights_ready() -> Vec<Ready> {
    state()
        .statuses
        .iter()
        .filter_map(|(path, status)| match status {
            Status::Found { found, seen: false } if !found.moments.is_empty() => {
                Some(Ready { path: path.clone(), count: found.moments.len() })
            }
            _ => None,
        })
        .collect()
}

/// A search running or waiting, for the small live chip on the Library and Home.
#[derive(Serialize)]
pub struct Running {
    path: PathBuf,
    status: Status,
}

/// The searches running or waiting, the running one first, each by its first part.
#[tauri::command]
pub fn highlights_running() -> Vec<Running> {
    let mut s = state();
    let heads: Vec<PathBuf> = s.running.iter().map(|(p, _)| p.clone()).chain(s.waiting.iter().cloned()).collect();
    heads
        .into_iter()
        .filter_map(|path| {
            let status = status_of(&mut s, &path)?.clone();
            matches!(status, Status::Waiting | Status::Finding { .. }).then_some(Running { path, status })
        })
        .collect()
}

/// Stops finding highlights in the recording `path` belongs to (waiting or running), all its parts.
#[tauri::command]
pub fn cancel_highlights(app: AppHandle, path: String) {
    let parts = highlights::parts_of(Path::new(&path));
    let head = parts.first().cloned().unwrap_or_else(|| PathBuf::from(&path));
    highlights::todo_done(&head);
    let mut s = state();
    s.waiting.retain(|p| !same(p, &head));
    s.statuses.retain(|p, _| !parts.iter().any(|part| same(p, part)));
    s.asked.retain(|p, _| !same(p, &head));
    s.automatic.retain(|p| !same(p, &head));
    if let Some((p, Some(child))) = s.running.as_mut()
        && same(p, &head)
    {
        let _ = child.kill();
    }
    drop(s);
    changed(&app);
}

/// Opens a searched file in the default player (Play for a file outside the Library). Only files
/// with highlights: the page can't open just any path.
#[tauri::command]
pub fn open_highlights_source(path: String) -> Result<(), String> {
    let path = PathBuf::from(path);
    let length = length_ms(&Settings::load().unwrap_or_default());
    let found = matches!(status_of(&mut state(), &path), Some(Status::Found { .. }));
    if !found && highlights::kept(&path, length).is_none() {
        return Err("Find highlights in this file first.".into());
    }
    // Windows opens it by its extension: only a video, never a program that also passed as one.
    backsight_engine::library::picked_file(&path)?;
    if !backsight_engine::library::is_media(&path) {
        return Err("Backsight only opens videos here.".into());
    }
    backsight_engine::system::open_path(&path, false).map_err(|e| {
        tracing::warn!("opening {} failed: {e}", path.display());
        "Windows couldn't open that file. Check which app is set to open it.".to_owned()
    })
}

/// Kills a running search; at quit.
pub fn stop() {
    if let Some((_, Some(child))) = state().running.as_mut() {
        let _ = child.kill();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::process::{Command, Stdio};
    use std::sync::mpsc;

    /// Tests that change the turn or the queue take turns.
    static SERIAL: Mutex<()> = Mutex::new(());

    #[test]
    fn vertical_clips_go_first_one_at_a_time_and_run_while_a_search_waits_between_steps() {
        let _serial = SERIAL.lock().unwrap_or_else(PoisonError::into_inner);
        let search = take_turn().expect("nothing else runs");
        let (tx, rx) = mpsc::channel();
        let (tx2, rx2) = mpsc::channel();
        let (done, finish) = mpsc::channel::<()>();
        let first = std::thread::spawn(move || {
            let turn = vertical_turn(|| false);
            tx.send(turn.borrowed).unwrap();
            let _ = finish.recv(); // made until told
        });
        assert!(rx.recv_timeout(Duration::from_millis(600)).is_err(), "waits while the search reads");
        turns().paused = true; // the search reached a step and waits
        assert_eq!(rx.recv_timeout(Duration::from_secs(5)), Ok(true), "runs on the waiting search's turn");
        let second = std::thread::spawn(move || tx2.send(vertical_turn(|| false).turn.is_some()).unwrap());
        assert!(rx2.recv_timeout(Duration::from_millis(600)).is_err(), "a second one doesn't borrow too");
        turns().paused = false;
        drop(search); // the search ends while the first is still made
        assert!(rx2.recv_timeout(Duration::from_millis(600)).is_err(), "nor takes the freed turn meanwhile");
        done.send(()).unwrap();
        first.join().unwrap();
        assert_eq!(rx2.recv_timeout(Duration::from_secs(5)), Ok(true), "then it takes the turn");
        second.join().unwrap();
        let t = turns();
        assert_eq!((t.verticals, t.borrowed), (0, false));
        drop(t);

        let made = vertical_turn(|| false);
        assert!(take_turn().is_none(), "no short or search meanwhile");
        drop(made);
        turns().verticals += 1; // one waiting
        assert!(take_turn().is_none(), "a waiting short or search gives the turn up");
        turns().verticals -= 1;
        assert!(take_turn().is_some());
    }

    #[test]
    fn the_search_goes_on_after_a_line_and_damaged_text_doesnt_stop_the_reading() {
        let mut child = Command::new("cmd")
            .args(["/c", "echo PROGRESS 10& echo LOG timing& echo NEXT?& set /p x=& echo FOUND []"])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        let (stdout, stdin) = (child.stdout.take().unwrap(), child.stdin.take().unwrap());
        let (seen, asked) = (std::cell::RefCell::new(Vec::new()), std::cell::Cell::new(0));
        let out = read_child(stdout, stdin, |p| seen.borrow_mut().push(p), || asked.set(asked.get() + 1));
        child.wait().unwrap();
        assert_eq!((seen.into_inner(), asked.get()), (vec![Said::Progress(10)], 1));
        assert!(!out.contains("timing"), "log lines go to the log: {out}");
        assert!(out.lines().last().is_some_and(|l| l.trim_end() == "FOUND []"), "went on after the line: {out}");

        let damaged = &b"PROGRESS 5\r\n\xff\xfe not text\nFOUND []\n"[..];
        let out = read_child(damaged, std::io::sink(), |_| {}, || {});
        assert!(out.ends_with("FOUND []\n"), "{out}");

        let live = br#"LIVE {"stages":["sound","listen"],"stage":"listen","line":"Listening to what's said: 1:00 of 2:00","slow":false}
LIVE {broken
FOUND []
"#;
        let seen = std::cell::RefCell::new(Vec::new());
        read_child(&live[..], std::io::sink(), |p| seen.borrow_mut().push(p), || {});
        let seen = seen.into_inner();
        assert!(
            matches!(&seen[..], [Said::Live(l)] if l.line.starts_with("Listening") && l.stage == highlights::Stage::Listen),
            "{seen:?}"
        );
    }

    /// Stop works at once whatever the search is doing (listening, or waiting up to a minute after
    /// "too many requests"): its process is ended, and reading its lines ends with it.
    #[test]
    fn cancel_ends_a_search_waiting_inside_at_once() {
        let _serial = SERIAL.lock().unwrap_or_else(PoisonError::into_inner);
        let head = PathBuf::from(r"C:\v\Waiting.mkv");
        // One process (no child of its own holding the pipe open) that prints, then waits a minute.
        let mut child = Command::new("powershell")
            .args(["-NoProfile", "-Command", "Write-Output 'PROGRESS 80'; [Console]::Out.Flush(); Start-Sleep 60"])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        let (stdout, stdin) = (child.stdout.take().unwrap(), child.stdin.take().unwrap());
        state().running = Some((head.clone(), Some(child)));
        let (tx, rx) = mpsc::channel();
        let reader = std::thread::spawn(move || {
            read_child(stdout, stdin, |p| drop(tx.send(p)), || {});
        });
        assert_eq!(rx.recv_timeout(Duration::from_secs(20)), Ok(Said::Progress(80)), "it runs");
        let pressed = std::time::Instant::now();
        if let Some((_, Some(child))) = state().running.as_mut() {
            let _ = child.kill(); // as Cancel does
        }
        reader.join().unwrap();
        assert!(pressed.elapsed() < Duration::from_secs(2), "stopped at once: {:?}", pressed.elapsed());
        if let Some((_, Some(mut child))) = state().running.take() {
            let _ = child.wait();
        }
    }

    #[test]
    fn a_search_waiting_between_steps_stops_waiting_when_cancelled_and_the_wait_is_counted() {
        let _serial = SERIAL.lock().unwrap_or_else(PoisonError::into_inner);
        let head = PathBuf::from(r"C:\v\Game.mkv");
        let child = Command::new("cmd").args(["/c", "for /l %i in (0,0,1) do @rem"]).spawn().unwrap();
        state().running = Some((head.clone(), Some(child)));
        turns().verticals += 1; // a vertical clip runs
        let cancel = std::thread::spawn(|| {
            std::thread::sleep(Duration::from_millis(700));
            if let Some((_, Some(child))) = state().running.as_mut() {
                let _ = child.kill(); // as Cancel does
            }
        });
        let paused = AtomicU64::new(0);
        let started = std::time::Instant::now();
        wait_between(Path::new(r"c:\v\game.mp4"), &paused); // its MP4 copy names the same search
        cancel.join().unwrap();
        assert!(started.elapsed() < Duration::from_secs(5), "stopped waiting");
        assert!(paused.load(Relaxed) >= 500, "the wait is left out of the time limit");
        if let Some((_, Some(mut child))) = state().running.take() {
            let _ = child.wait();
        }
        let mut t = turns();
        (t.verticals, t.paused) = (t.verticals - 1, false);
    }
}
