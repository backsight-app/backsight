//! Making shorts (ADR 0019): the highlights the user kept, made one at a time, each in its own
//! low-priority process (`backsight_engine::shorts`), taking turns with finding highlights.

use backsight_engine::highlights::sheet_key;
use backsight_engine::shorts::{self, Request};
use serde::Serialize;
use std::collections::VecDeque;
use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};
use std::process::Child;
use std::sync::atomic::Ordering::Relaxed;
use std::sync::{Condvar, Mutex, MutexGuard, PoisonError};
use std::time::Duration;
use tauri::{AppHandle, Emitter, Manager};

/// One short asked for, and how it stands.
#[derive(Debug, Clone, Serialize)]
pub struct Item {
    request: Request,
    #[serde(flatten)]
    state: State,
    /// A plain sentence about how it was made (x264 stood in for the graphics card).
    #[serde(skip_serializing_if = "Option::is_none")]
    note: Option<String>,
    /// What the knowledge bank changed in it (ADR 0022), each with "This was wrong".
    #[serde(skip_serializing_if = "Vec::is_empty")]
    used: Vec<backsight_knowledge::Used>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum State {
    Waiting,
    Making { percent: u8 },
    Made { path: PathBuf },
    Failed { message: String },
}

#[derive(Default)]
struct Queue {
    /// Every short asked for since start, in order (the sheet shows "Made · Open" from it).
    items: Vec<Item>,
    waiting: VecDeque<Request>,
    running: Option<(Request, Child)>,
    /// The one being made when it was cancelled: killed, its maker still waits on it. Out of
    /// `running` at once, so asking for it again queues it anew.
    stopped: Option<Child>,
}

static QUEUE: Mutex<Queue> =
    Mutex::new(Queue { items: Vec::new(), waiting: VecDeque::new(), running: None, stopped: None });
static WAKE: Condvar = Condvar::new();

fn queue() -> MutexGuard<'static, Queue> {
    QUEUE.lock().unwrap_or_else(PoisonError::into_inner)
}

fn changed(app: &AppHandle) {
    let _ = app.emit("shorts-changed", ());
}

fn set(q: &mut Queue, request: &Request, state: State) {
    match q.items.iter_mut().rev().find(|i| &i.request == request) {
        Some(item) => item.state = state,
        None => q.items.push(Item { request: request.clone(), state, note: None, used: Vec::new() }),
    }
}

/// Starts the maker, once, at app start: shorts not made when Backsight last ended wait again,
/// unless one was being made at two crashes in a row (it then shows as failed).
pub fn start(app: &AppHandle) {
    let (resume, cut_off) = shorts::pickup();
    {
        let mut q = queue();
        for r in cut_off {
            let message = "Backsight closed twice while making this short, so it stopped trying. Try again.".to_owned();
            set(&mut q, &r, State::Failed { message });
        }
        for r in resume {
            set(&mut q, &r, State::Waiting);
            q.waiting.push_back(r);
        }
    }
    let exe = match std::env::current_exe() {
        Ok(exe) => exe,
        Err(e) => return tracing::warn!("making shorts is off: Backsight can't find its own program file: {e}"),
    };
    let app = app.clone();
    std::thread::spawn(move || {
        loop {
            let request = {
                let mut q = queue();
                while q.waiting.is_empty() {
                    q = WAKE.wait(q).unwrap_or_else(PoisonError::into_inner);
                }
                q.waiting.front().cloned().expect("not empty")
            };
            if busy(&app) {
                std::thread::sleep(Duration::from_secs(5));
                continue;
            }
            let Some(_turn) = crate::highlights::take_turn() else {
                std::thread::sleep(Duration::from_secs(1));
                continue;
            };
            run(&app, &exe, &request);
        }
    });
}

/// Recording, the PC falling behind or quitting: wait.
fn busy(app: &AppHandle) -> bool {
    let engine = app.state::<crate::Engine>();
    engine.quitting.load(Relaxed) || engine.recording.load(Relaxed) || crate::setup::overload_status().is_some()
}

fn run(app: &AppHandle, exe: &Path, request: &Request) {
    let mut child = match shorts::spawn(exe, request) {
        Ok(c) => c,
        Err(e) => {
            tracing::warn!("couldn't start making a short: {e}");
            return done(
                app,
                request,
                Err("Backsight couldn't start making the short. Restart Backsight and try again.".into()),
            );
        }
    };
    let stdout = child.stdout.take().expect("piped");
    {
        let mut q = queue();
        if q.waiting.front() != Some(request) || app.state::<crate::Engine>().quitting.load(Relaxed) {
            let _ = child.kill();
            let _ = child.wait();
            return;
        }
        q.waiting.pop_front();
        q.running = Some((request.clone(), child));
        set(&mut q, request, State::Making { percent: 0 });
        // Under the lock, as `stop` writes its "stopped", so a quit is never recorded as a crash.
        shorts::note_started(request, true);
    }
    changed(app);
    // A recording starting (or quitting) stops the short; it waits its turn again.
    let watch_app = app.clone();
    let watched = request.clone();
    let watcher = std::thread::spawn(move || {
        loop {
            std::thread::sleep(Duration::from_millis(500));
            let mut q = queue();
            let Some((r, child)) = q.running.as_mut() else { return };
            if r != &watched || child.try_wait().ok().flatten().is_some() {
                return;
            }
            if busy(&watch_app) {
                let _ = child.kill();
                q.waiting.push_front(watched.clone());
                set(&mut q, &watched, State::Waiting);
                drop(q);
                shorts::note_started(&watched, false);
                return;
            }
        }
    });
    let mut out = String::new();
    let mut part = None;
    let mut note = None;
    for line in BufReader::new(stdout).lines().map_while(Result::ok) {
        if part.is_none()
            && let Some(p) = shorts::part(&line)
        {
            shorts::note_part(request, &p);
            part = Some(p);
        }
        note = note.or_else(|| shorts::note(&line));
        if let Some(percent) = shorts::progress(&line) {
            let mut q = queue();
            // Not after Cancel or a put-back: a late line must not bring the short back as "Making".
            let ours = q.running.as_ref().is_some_and(|(r, _)| r == request);
            if ours && q.items.iter().any(|i| &i.request == request) {
                set(&mut q, request, State::Making { percent });
                drop(q);
                changed(app);
            }
        }
        out.push_str(&line);
        out.push('\n');
    }
    let _ = watcher.join();
    let (child, cancelled) = {
        let mut q = queue();
        let cancelled = q.running.is_none();
        (q.running.take().map(|(_, c)| c).or_else(|| q.stopped.take()), cancelled)
    };
    if let Some(mut c) = child {
        let _ = c.wait();
    }
    let put_back = queue().waiting.front() == Some(request);
    let answer = shorts::answer(&out);
    // Killed part-way: its half-written file goes (a finished short has no `.part` left).
    if (answer.is_none() || cancelled)
        && let Some(part) = part.filter(|p| p.is_file())
    {
        let _ = std::fs::remove_file(part);
    }
    match answer {
        // Stopped just after it was made: it is made all the same.
        Some(Ok(path)) => {
            set_note(request, note, &out);
            done(app, request, Ok(path));
        }
        _ if cancelled => changed(app),
        Some(answer) => {
            set_note(request, note, &out);
            done(app, request, answer);
        }
        None if put_back || app.state::<crate::Engine>().quitting.load(Relaxed) => changed(app),
        None => done(app, request, Err("Making the short stopped unexpectedly. Try again.".into())),
    }
}

fn set_note(request: &Request, note: Option<String>, out: &str) {
    if let Some(item) = queue().items.iter_mut().rev().find(|i| &i.request == request) {
        item.note = note;
        item.used = out.lines().filter_map(shorts::used).collect();
    }
}

fn done(app: &AppHandle, request: &Request, answer: Result<PathBuf, String>) {
    let (title, body, state) = match answer {
        Ok(path) => {
            let name = path.file_name().unwrap_or_default().to_string_lossy().into_owned();
            ("Short saved", crate::in_library(&name), State::Made { path })
        }
        Err(message) => {
            tracing::warn!("short from {} failed: {message}", request.source.display());
            ("Couldn't make the short", message.clone(), State::Failed { message })
        }
    };
    shorts::note_done(request);
    let mut q = queue();
    q.waiting.retain(|r| r != request);
    set(&mut q, request, state);
    drop(q);
    let _ = app.emit("library-changed", ());
    changed(app);
    crate::notify(app, title, &body);
}

/// Makes these shorts, one after another, in the background; the sheet follows `shorts-changed`.
#[tauri::command]
pub async fn make_shorts(app: AppHandle, requests: Vec<Request>) -> Result<(), String> {
    // Off the window's thread: framing reads the knowledge bank, which may wait for a helper process.
    tauri::async_runtime::spawn_blocking(move || ask_for(&app, requests)).await.map_err(|e| e.to_string())?
}

fn ask_for(app: &AppHandle, mut requests: Vec<Request>) -> Result<(), String> {
    // A sheet holds a few dozen; this only stops a runaway caller filling the queue.
    if requests.len() > 200 {
        return Err("That's too many shorts at once. Pick 200 or fewer.".into());
    }
    for r in &requests {
        backsight_engine::library::picked_file(&r.source)?;
    }
    let longest = backsight_encode::short::LONGEST_MS;
    if requests.iter().any(|r| r.end_ms <= r.start_ms || r.end_ms - r.start_ms > longest) {
        return Err(format!("A short is between 1 second and {} minutes long.", longest / 60_000));
    }
    // How each is framed is Backsight's to say (the setting, the game's webcam box), not the window's.
    let settings = backsight_config::Settings::load().unwrap_or_default();
    requests.iter_mut().for_each(|r| shorts::frame(r, &settings));
    shorts::note_asked(&requests);
    let mut q = queue();
    requests.into_iter().for_each(|r| ask(&mut q, r));
    WAKE.notify_one();
    drop(q);
    changed(app);
    Ok(())
}

/// Every short asked for since Backsight started, and how each stands.
#[tauri::command]
pub fn shorts_status() -> Vec<Item> {
    queue().items.clone()
}

/// Stops the shorts of `source` not made yet (the one being made, and the waiting ones); other
/// videos' shorts carry on.
#[tauri::command]
pub fn cancel_shorts(app: AppHandle, source: String) {
    let source = PathBuf::from(source);
    shorts::note_cancelled(&source);
    cancel(&mut queue(), &source);
    changed(&app);
}

/// Queues `r` unless it is waiting or being made already.
fn ask(q: &mut Queue, r: Request) {
    let running = q.running.as_ref().is_some_and(|(x, _)| x == &r);
    if !running && !q.waiting.contains(&r) {
        set(q, &r, State::Waiting);
        q.waiting.push_back(r);
    }
}

fn cancel(q: &mut Queue, source: &Path) {
    q.waiting.retain(|r| r.source != source);
    q.items.retain(|i| i.request.source != source || matches!(i.state, State::Made { .. } | State::Failed { .. }));
    if q.running.as_ref().is_some_and(|(r, _)| r.source == source)
        && let Some((_, mut child)) = q.running.take()
    {
        let _ = child.kill();
        q.stopped = Some(child);
    }
}

/// Sheet edits not on disk yet, newest per sheet. A save comes per letter typed in a title, so
/// they are written off the window's thread a moment after the last one, and at quit.
static PENDING: Mutex<Vec<(String, serde_json::Value)>> = Mutex::new(Vec::new());
static PENDING_WAKE: Condvar = Condvar::new();
/// One writer at a time, so an older edit never lands after a newer one.
static WRITING: Mutex<()> = Mutex::new(());
/// The same for the fix counts fed to the knowledge bank, taken before `WRITING` is let go.
static FEEDING: Mutex<()> = Mutex::new(());

/// Whether two sheet keys name the same sheet on disk (a recording and its MP4 copy share one).
fn same_sheet(a: &str, b: &str) -> bool {
    let ((pa, ma), (pb, mb)) = (sheet_key(a), sheet_key(b));
    ma == mb && backsight_engine::highlights::same_video(&pa, &pb)
}

fn pending() -> MutexGuard<'static, Vec<(String, serde_json::Value)>> {
    PENDING.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Writes every pending sheet now.
fn flush_sheets() {
    let one = WRITING.lock().unwrap_or_else(PoisonError::into_inner);
    let written: Vec<_> = std::mem::take(&mut *pending())
        .into_iter()
        .map(|(key, sheet)| {
            let (path, manual) = sheet_key(&key);
            backsight_engine::highlights::keep_sheet(&path, manual, &sheet);
            (path, manual, sheet)
        })
        .collect();
    // Counted after the sheets are on disk (the bank may wait for a helper process), in their order.
    let _feeding = FEEDING.lock().unwrap_or_else(PoisonError::into_inner);
    drop(one);
    for (path, manual, sheet) in written {
        backsight_engine::knowledge::feed_sheet(&path, manual, &sheet);
    }
}

/// Keeps the sheet's edits for `path` (titles, edges, which to keep), also after a restart.
#[tauri::command]
pub fn save_sheet(path: String, sheet: serde_json::Value) {
    // A real sheet is a few KB; a huge one would only fill the drive and slow every read.
    if sheet.to_string().len() > 1 << 20 {
        tracing::warn!("shorts: a sheet over 1 MB wasn't kept");
        return;
    }
    static WRITER: std::sync::Once = std::sync::Once::new();
    WRITER.call_once(|| {
        std::thread::spawn(|| {
            loop {
                let mut p = pending();
                while p.is_empty() {
                    p = PENDING_WAKE.wait(p).unwrap_or_else(PoisonError::into_inner);
                }
                drop(p);
                std::thread::sleep(Duration::from_millis(300));
                flush_sheets();
            }
        });
    });
    let mut p = pending();
    p.retain(|(k, _)| !same_sheet(k, &path));
    p.push((path, sheet));
    PENDING_WAKE.notify_one();
}

#[tauri::command]
pub fn sheet_for(path: String) -> Option<serde_json::Value> {
    if let Some((_, s)) = pending().iter().find(|(k, _)| same_sheet(k, &path)) {
        return Some(s.clone());
    }
    // Not while a write is under way, which could be this sheet's.
    let _one = WRITING.lock().unwrap_or_else(PoisonError::into_inner);
    let (video, manual) = sheet_key(&path);
    backsight_engine::highlights::sheet_of(&video, manual)
}

/// Opens a short just made (its "Open" button), also when it's outside the Library's folders.
#[tauri::command]
pub fn open_short(path: String) -> Result<(), String> {
    let path = PathBuf::from(path);
    let made = queue().items.iter().any(|i| matches!(&i.state, State::Made { path: p } if p == &path));
    if !made {
        return Err("Backsight can't find that short.".into());
    }
    backsight_engine::system::open_path(&path, false).map_err(|e| {
        tracing::warn!("opening {} failed: {e}", path.display());
        "Windows couldn't open that file. Check which app is set to open it.".to_owned()
    })
}

/// The game of a video and the webcam box (ADR 0021) and kind of video remembered for it.
#[derive(Debug, Serialize)]
pub struct FacecamInfo {
    game: String,
    facecam: Option<backsight_encode::framing::Facecam>,
    kind: Option<String>,
}

fn game(path: &Path) -> Result<String, String> {
    let settings = backsight_config::Settings::load().unwrap_or_default();
    settings.general.video_dir().ok_or("Pick a folder for clips on Backsight's General page.")?;
    Ok(backsight_engine::knowledge::game(path))
}

#[tauri::command]
pub async fn facecam_for(path: String) -> Result<FacecamInfo, String> {
    // Off the window's thread, like every command that reads the knowledge bank.
    tauri::async_runtime::spawn_blocking(move || {
        let game = game(Path::new(&path))?;
        Ok(FacecamInfo { facecam: shorts::facecam_of(&game), kind: shorts::video_kind_of(&game), game })
    })
    .await
    .map_err(|e| e.to_string())?
}

/// Remembers the kind of video chosen for `path`'s game, suggested for its next videos.
#[tauri::command]
pub async fn set_video_kind(path: String, kind: String) -> Result<(), String> {
    tauri::async_runtime::spawn_blocking(move || shorts::remember_video_kind(&game(Path::new(&path))?, &kind))
        .await
        .map_err(|e| e.to_string())?
}

/// Remembers (or with `None` forgets) the webcam box for `path`'s game.
#[tauri::command]
pub async fn set_facecam(path: String, facecam: Option<backsight_encode::framing::Facecam>) -> Result<(), String> {
    tauri::async_runtime::spawn_blocking(move || {
        shorts::remember_facecam(&game(Path::new(&path))?, facecam)?;
        // Counted as a fix in the sheet (the plan's fix counter).
        backsight_engine::knowledge::crop_moved(Path::new(&path));
        Ok(())
    })
    .await
    .map_err(|e| e.to_string())?
}

/// "This was wrong" on a line saying what the knowledge bank changed: its facts stop steering at once.
#[tauri::command]
pub async fn knowledge_wrong(facts: Vec<i64>) -> Result<(), String> {
    // Off the window's thread: the bank may wait for a helper process that is writing.
    tauri::async_runtime::spawn_blocking(move || backsight_engine::knowledge::wrong(&facts))
        .await
        .map_err(|e| e.to_string())?
}

/// A still of the video (a JPEG of the keyframe about 10 % in, or at `at_ms`) to draw the webcam
/// box on, or for the sheet's strip when the window can't play the video.
#[tauri::command]
pub async fn video_still(path: String, at_ms: Option<u64>) -> Result<tauri::ipc::Response, String> {
    tauri::async_runtime::spawn_blocking(move || {
        backsight_engine::library::picked_file(Path::new(&path))?;
        static NEXT: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
        let n = NEXT.fetch_add(1, Relaxed);
        let tmp = std::env::temp_dir().join(format!("backsight-still-{}-{n}.jpg", std::process::id()));
        let made = backsight_engine::media_child::thumbnail_at(Path::new(&path), &tmp, at_ms)
            .and_then(|()| std::fs::read(&tmp).map_err(|e| e.to_string()));
        let _ = std::fs::remove_file(&tmp);
        made.map(tauri::ipc::Response::new).map_err(|e| {
            tracing::warn!("no still of {path}: {e}");
            "Backsight can't show a picture of this video.".to_owned()
        })
    })
    .await
    .map_err(|e| e.to_string())?
}

/// Kills a short being made, and writes the sheets' last edits; at quit. The short is made again at
/// the next start, and its `.part` deleted then (never shown in the Library).
pub fn stop() {
    flush_sheets();
    if let Some((request, child)) = queue().running.as_mut() {
        shorts::note_started(request, false);
        let _ = child.kill();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_short_stopped_while_being_made_can_be_asked_for_again_at_once() {
        let r: Request = serde_json::from_value(serde_json::json!({
            "source": r"C:\v\game.mp4", "start_ms": 0, "end_ms": 30_000, "shape": "9:16", "title": "a"
        }))
        .unwrap();
        let child = std::process::Command::new("cmd").args(["/c", "exit"]).spawn().unwrap();
        let mut q = Queue::default();
        set(&mut q, &r, State::Making { percent: 10 });
        q.running = Some((r.clone(), child));
        ask(&mut q, r.clone());
        assert!(q.waiting.is_empty(), "being made: not asked twice");
        cancel(&mut q, &r.source);
        assert!(q.running.is_none() && q.stopped.is_some(), "the slot is free; its maker still waits on it");
        assert!(q.items.is_empty());
        ask(&mut q, r.clone());
        assert_eq!(q.waiting, std::slice::from_ref(&r), "Make again right after Stop: queued");
        assert!(matches!(q.items[0].state, State::Waiting));
        let _ = q.stopped.take().unwrap().wait();
    }
}
