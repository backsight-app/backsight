//! The Learn page (ADR 0024): the videos Backsight learns from. Each command runs off the window's
//! thread: the knowledge bank may wait for a helper process that is writing.

use backsight_config::Settings;
use backsight_engine::{highlights, knowledge};
use backsight_knowledge::learn::{stage, state};
use std::{
    io::{BufRead, BufReader},
    path::{Path, PathBuf},
    sync::{
        Arc, Condvar, Mutex, PoisonError,
        atomic::{AtomicBool, Ordering::Relaxed},
    },
    time::Duration,
};
use tauri::{AppHandle, Emitter, Manager};

async fn off<T: Send + 'static>(f: impl FnOnce() -> Result<T, String> + Send + 'static) -> Result<T, String> {
    tauri::async_runtime::spawn_blocking(f).await.map_err(|e| e.to_string())?
}

/// How far learning is, for the Learn page.
#[derive(Debug, Clone, Default, serde::Serialize)]
pub struct Live {
    phase: &'static str,
    /// 0 to 100.
    percent: Option<u8>,
}

/// The learning running now: its video, how far it is (`line`: what it is doing), and its stop
/// flag (set by Stop, a recording starting or quitting; `by_user` says it was Stop).
struct Running {
    id: i64,
    live: Live,
    line: String,
    stop: Arc<AtomicBool>,
    by_user: bool,
}

static RUNNING: Mutex<Option<Running>> = Mutex::new(None);
static WAKE: (Mutex<bool>, Condvar) = (Mutex::new(false), Condvar::new());

fn running() -> std::sync::MutexGuard<'static, Option<Running>> {
    RUNNING.lock().unwrap_or_else(PoisonError::into_inner)
}

fn wake() {
    *WAKE.0.lock().unwrap_or_else(PoisonError::into_inner) = true;
    WAKE.1.notify_one();
}

fn changed(app: &AppHandle) {
    let _ = app.emit("learn-changed", ());
}

/// What the Learn page shows: its videos, the games to choose from, the running (`line`: what learning is doing), and whether the captions model is there to learn with.
#[derive(serde::Serialize)]
pub struct Page {
    #[serde(flatten)]
    learn: knowledge::Learn,
    live: Option<(i64, Live)>,
    line: String,
    can_listen: bool,
}

/// The Learn page's videos and the games to choose from.
#[tauri::command]
pub async fn learn_list() -> Result<Page, String> {
    off(|| {
        let learn = knowledge::learn_list()?;
        let (live, line) =
            running().as_ref().map(|r| (Some((r.id, r.live.clone())), r.line.clone())).unwrap_or_default();
        Ok(Page { learn, live, line, can_listen: highlights::can_listen() })
    })
    .await
}

/// Recording or quitting: learning now would take the processor from a game or a recording.
fn busy(app: &AppHandle) -> bool {
    let engine = app.state::<crate::Engine>();
    engine.quitting.load(Relaxed) || engine.recording.load(Relaxed)
}

/// The next video to learn from (with the captions model there): one whose file is gone fails.
fn next_to_learn(app: &AppHandle) -> Option<(i64, PathBuf, u32, bool)> {
    if !highlights::can_listen() {
        return None;
    }
    knowledge::learn_to_learn().into_iter().find_map(|(id, path, done, was)| {
        if path.is_file() {
            return Some((id, path, done, was));
        }
        // Learned before: what was learned stays, the stage added since is left out.
        if was {
            tracing::info!("learn: {} is gone; its new stages are left out", path.display());
            knowledge::learn_stage_done(id, stage::ALL);
            return None;
        }
        knowledge::learn_stage_state(id, state::FAILED, "Backsight can't find this video any more.");
        changed(app);
        None
    })
}

/// Starts the work, one video at a time: the videos to learn from (also one cut off when Backsight
/// last ended), and each one added later.
pub fn start(app: &AppHandle) {
    let app = app.clone();
    watch_folder(&app);
    std::thread::spawn(move || {
        left_from_the_downloader();
        loop {
            let learn = next_to_learn(&app);
            if learn.is_none() {
                // Also once a minute: the captions model may have arrived since.
                let woken = WAKE.0.lock().unwrap_or_else(PoisonError::into_inner);
                let (mut woken, _) = WAKE
                    .1
                    .wait_timeout_while(woken, Duration::from_secs(60), |w| !*w)
                    .unwrap_or_else(PoisonError::into_inner);
                *woken = false;
                continue;
            }
            if busy(&app) {
                std::thread::sleep(Duration::from_secs(5));
                continue;
            }
            if let Some((id, path, done, was)) = learn {
                learn_from(&app, id, &path, done, was);
            }
        }
    });
}

/// Lists each new video put in the Learning videos folder (see `learn_folder`), looking every
/// half minute, never while recording.
fn watch_folder(app: &AppHandle) {
    let app = app.clone();
    std::thread::spawn(move || {
        let kept = backsight_config::app_dir().ok().map(|d| d.join("learn-folder-offered.txt"));
        let mut watch = backsight_engine::learn_folder::Watch::new(kept);
        loop {
            std::thread::sleep(Duration::from_secs(30));
            if busy(&app) {
                continue;
            }
            let general = Settings::load().unwrap_or_default().general;
            let Some(folder) = general.learn_dir() else { continue };
            // A network share isn't looked at (Windows would sign in to it), nor the clips folder
            // (every clip would become a video to learn from).
            let clips = general.video_dir();
            if !backsight_engine::library::on_this_pc(&folder) || clips.is_some_and(|c| folder.starts_with(c)) {
                continue;
            }
            let listed = |path: &Path| {
                let path = path.to_string_lossy();
                knowledge::learn_list().is_ok_and(|l| l.videos.iter().any(|v| v.path == path))
            };
            let added = watch.look(&folder, |path| {
                // Already listed (added by hand, or changed in place since): not a second row.
                listed(path)
                    || knowledge::learn_add_file(path)
                        .inspect_err(|e| {
                            tracing::warn!("learn: a video in the Learning videos folder wasn't added: {e}")
                        })
                        .is_ok()
            });
            if added {
                wake();
                changed(&app);
            }
        }
    });
}

/// Sets `stop` when a recording starts or Backsight quits; ends once `done` or `stop` is set.
fn stop_when_busy(app: &AppHandle, stop: &Arc<AtomicBool>, done: &Arc<AtomicBool>) -> std::thread::JoinHandle<()> {
    let (app, stop, done) = (app.clone(), stop.clone(), done.clone());
    std::thread::spawn(move || {
        while !done.load(Relaxed) && !stop.load(Relaxed) {
            if busy(&app) {
                stop.store(true, Relaxed);
            }
            std::thread::sleep(Duration::from_millis(200));
        }
    })
}

/// Learns from video `id` (`path`) in its own process the stages not in `done`: what is said
/// (names, the game's voice lines), then a short video's style. Stopped part way, it goes on later
/// where it stopped (each stage done and the words read so far are kept). `was`: it was learned
/// before and only lacks a stage added since, so it never ends failed or stopped.
// shortcut: may run beside a highlights search after a recording (two listeners, both below normal
// priority); wait for the search if a PC is seen struggling.
fn learn_from(app: &AppHandle, id: i64, path: &Path, done: u32, was: bool) {
    let exe = match std::env::current_exe() {
        Ok(exe) => exe,
        Err(e) => {
            tracing::warn!("learn: can't find Backsight's own program: {e}");
            return std::thread::sleep(BACK_OFF);
        }
    };
    let stop = Arc::new(AtomicBool::new(false));
    let live = Live { phase: "Learning", ..Live::default() };
    *running() = Some(Running { id, live, line: String::new(), stop: stop.clone(), by_user: false });
    knowledge::learn_stage_state(id, state::LEARNING, "");
    changed(app);
    let finished = Arc::new(AtomicBool::new(false));
    let answer = match highlights::learn_spawn(&exe, path, done) {
        Ok(mut child) => {
            let out = child.stdout.take().expect("piped");
            let child = Arc::new(Mutex::new(child));
            let watcher = stop_when_busy(app, &stop, &finished);
            // Ends the process once stopped (its output then closes and the reading below ends).
            let killer = {
                let (child, stop, finished) = (child.clone(), stop.clone(), finished.clone());
                std::thread::spawn(move || {
                    while !finished.load(Relaxed) && !stop.load(Relaxed) {
                        std::thread::sleep(Duration::from_millis(200));
                    }
                    if stop.load(Relaxed) {
                        let _ = child.lock().unwrap_or_else(PoisonError::into_inner).kill();
                    }
                })
            };
            let mut answer = None;
            let mut stages = done;
            for l in BufReader::new(out).split(b'\n').map_while(Result::ok) {
                let l = String::from_utf8_lossy(&l);
                let l = l.trim_end();
                if let Some(p) = highlights::progress(l) {
                    if let Some(r) = running().as_mut() {
                        r.live.percent = Some(p.min(99));
                    }
                    changed(app);
                } else if let Some(live) = highlights::live(l) {
                    if let Some(r) = running().as_mut() {
                        r.line = live.line;
                    }
                    changed(app);
                } else if let Some(log) = highlights::log_line(l) {
                    tracing::info!("{log}");
                } else if let Some(stage) = highlights::stage_done(l) {
                    stages |= stage;
                    knowledge::learn_stage_done(id, stage);
                } else if let Some(a) = highlights::learned(l) {
                    answer = Some(a);
                }
            }
            let _ = child.lock().unwrap_or_else(PoisonError::into_inner).wait();
            finished.store(true, Relaxed);
            let _ = watcher.join();
            let _ = killer.join();
            // Every stage said it was done: learned, whatever came after (a broken pipe).
            if stages & stage::ALL == stage::ALL { Some(Ok(())) } else { answer }
        }
        Err(e) => {
            tracing::warn!("learn: the learning process didn't start: {e}");
            Some(Err("Backsight couldn't start learning. Try again.".into()))
        }
    };
    let by_user = running().take().is_some_and(|r| r.by_user);
    let name = path.file_stem().unwrap_or_default().to_string_lossy().into_owned();
    let kept = match answer {
        Some(Ok(())) => {
            // Every stage said it was done; this keeps it learned if a line was lost.
            let kept = knowledge::learn_stage_done(id, stage::ALL);
            // Only a new video: one learned before only gained a stage added since.
            if kept && !was {
                let text = format!("Backsight learned what is said in {name}.");
                crate::notify(app, "Learned from a video", &text);
            }
            kept
        }
        // A recording started or Backsight is quitting: it goes on later where it stopped.
        _ if stop.load(Relaxed) && !by_user && !matches!(answer, Some(Err(_))) => {
            knowledge::learn_stage_state(id, state::READY, "")
        }
        // Learned before: it stays learned without the new stage, never failed or stopped.
        _ if was => {
            tracing::info!("learn: the new stages of {name} were left out: {answer:?}");
            knowledge::learn_stage_done(id, stage::ALL)
        }
        // Said before a stop that came after it: it failed.
        Some(Err(message)) => {
            let kept = knowledge::learn_stage_state(id, state::FAILED, &message);
            if kept {
                crate::notify(app, "Couldn't learn from a video", &message);
            }
            kept
        }
        _ if stop.load(Relaxed) => knowledge::learn_stage_state(id, state::STOPPED, ""),
        None => knowledge::learn_stage_state(id, state::FAILED, "Learning stopped before the end. Try again."),
    };
    changed(app);
    // The bank didn't keep it: the same video would come straight back.
    if !kept {
        std::thread::sleep(BACK_OFF);
    }
}

/// How long the worker waits before trying again after the bank didn't keep a result.
const BACK_OFF: Duration = Duration::from_secs(60);

/// Why a video whose file was deleted can't be learned again (Start over, a new game or owner).
const KEPT: &str = "The video was deleted, so Backsight can't learn from it again. Forget it instead.";

/// **Try again** on a failed learning, and **Resume** a stopped one: each goes on where it stopped.
#[tauri::command]
pub async fn learn_retry(id: i64) -> Result<(), String> {
    off(move || {
        knowledge::learn_stage_state(id, state::READY, "");
        wake();
        Ok(())
    })
    .await
}

/// **Start over**: what was learned from video `id` goes, and it is learned again from the start.
#[tauri::command]
pub async fn learn_start_over(id: i64) -> Result<(), String> {
    off(move || {
        if running().as_ref().is_some_and(|r| r.id == id) {
            return Err("Stop learning first, then start over.".into());
        }
        let video = knowledge::learn_list()?.videos.into_iter().find(|v| v.id == id);
        if video.as_ref().is_some_and(|v| v.state == state::KEPT) {
            return Err(KEPT.into());
        }
        let path = video.map(|v| v.path);
        // The words first: once the row is ready again the worker may start on it.
        if let Some(path) = path.filter(|p| !p.is_empty()) {
            highlights::forget_words(Path::new(&path));
        }
        knowledge::learn_start_over(id)?;
        wake();
        Ok(())
    })
    .await
}

/// **Stop** learning (Resume goes on where it stopped, Start over begins again).
#[tauri::command]
pub async fn learn_stop(id: i64) -> Result<(), String> {
    off(move || {
        if let Some(r) = running().as_mut().filter(|r| r.id == id) {
            r.by_user = true;
            r.stop.store(true, Relaxed);
        } else {
            // A video left "learning" when Backsight last ended.
            knowledge::learn_stage_state(id, state::STOPPED, "");
        }
        Ok(())
    })
    .await
}

/// Adds these video files (from the file picker or dropped on the page). Each one that can't be
/// added says why; the others are added.
#[tauri::command]
pub async fn learn_add_files(paths: Vec<PathBuf>) -> Result<(), String> {
    off(move || {
        let failed: Vec<String> = paths.iter().filter_map(|p| knowledge::learn_add_file(p).err()).collect();
        wake();
        if failed.is_empty() { Ok(()) } else { Err(failed.join(" ")) }
    })
    .await
}

/// "Which game is this?" and "Whose video?" for video `id`.
#[tauri::command]
pub async fn learn_choose(id: i64, game: String, own: bool) -> Result<(), String> {
    off(move || {
        let before = knowledge::learn_list()?.videos.into_iter().find(|v| v.id == id);
        if before.as_ref().is_some_and(|v| v.state == state::KEPT) {
            return Err(KEPT.into());
        }
        knowledge::learn_choose(id, &game, own)?;
        // Being learned now under another game or owner: stopped, then learned again from the start.
        let file = before
            .as_ref()
            .is_some_and(|v| !v.path.is_empty() && (!v.game.eq_ignore_ascii_case(game.trim()) || v.own != own));
        if let Some(r) = running().as_ref().filter(|r| file && r.id == id) {
            r.stop.store(true, Relaxed);
        }
        // Listened to again with the new game's name.
        if let Some(v) = before.filter(|v| !v.path.is_empty() && !v.game.eq_ignore_ascii_case(game.trim())) {
            highlights::forget_words(Path::new(&v.path));
        }
        // With a game chosen it can be learned from (again, when the game or owner changed).
        wake();
        Ok(())
    })
    .await
}

/// **What Backsight learned** from video `id`.
#[tauri::command]
pub async fn learn_learned(id: i64) -> Result<Vec<backsight_knowledge::learn::Learned>, String> {
    off(move || knowledge::learned_from(id)).await
}

/// **Delete the video, keep what was learned**: the learned video's file goes to the Recycle Bin;
/// its row and what was learned from it stay.
#[tauri::command]
pub async fn learn_delete_video(id: i64) -> Result<(), String> {
    off(move || {
        let v = knowledge::learn_list()?.videos.into_iter().find(|v| v.id == id);
        let Some(v) = v.filter(|v| v.state == state::LEARNED && !v.path.is_empty() && !v.source_url.is_empty()) else {
            // A file the user added stays theirs: only one Backsight downloaded goes from here.
            return Err("Only a video Backsight downloaded and finished learning from can be deleted here.".into());
        };
        let path = PathBuf::from(&v.path);
        // The row may point at the user's own copy since (added again from another folder).
        let folder = Settings::load().unwrap_or_default().general.learn_dir();
        if !folder.is_some_and(|f| path.starts_with(f)) {
            return Err(
                "Backsight only deletes videos in your Learning videos folder. Delete this one yourself.".into()
            );
        }
        // Another file saved under its name since (the same link downloaded again) isn't touched.
        if path.exists() && knowledge::learn_same_file(id, &path) {
            backsight_engine::system::recycle(&[path]).map_err(|e| {
                tracing::warn!("learn: couldn't delete {}: {e}", v.path);
                "Backsight couldn't delete the video. Close any app using it and try again.".to_owned()
            })?;
        }
        knowledge::learn_kept(id)
    })
    .await
}

/// What the link downloader (until 0.1.25) left: its programs (yt-dlp and Deno, which nothing
/// updates any more), the half-done downloads in the Learning videos folder, and links that never
/// became a file (they now say to add the file). Downloaded videos are the user's and stay.
fn left_from_the_downloader() {
    knowledge::learn_links_left();
    if let Ok(dir) = backsight_config::app_dir() {
        remove_folder(&dir.join("tools"));
    }
    if let Some(folder) = Settings::load().unwrap_or_default().general.learn_dir() {
        left_folder(&folder);
    }
}

/// The Learning videos folder moved away from `old` (or Backsight started): the half-done
/// downloads there go. Only the numbered folders the downloader made, and `.downloading` itself
/// only when that leaves it empty: another program's folder of that name stays.
pub fn left_folder(old: &Path) {
    let work = old.join(".downloading");
    if !std::fs::symlink_metadata(&work).is_ok_and(|m| m.is_dir()) {
        return; // missing, or a link: nothing of the downloader's
    }
    for e in std::fs::read_dir(&work).into_iter().flatten().flatten() {
        if e.file_name().to_str().is_some_and(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit())) {
            remove_folder(&e.path());
        }
    }
    let _ = std::fs::remove_dir(&work);
}

/// Deletes folder `dir` and what is in it, unless it is a link or junction (that would point the
/// delete at another folder).
fn remove_folder(dir: &Path) {
    let real = std::fs::symlink_metadata(dir).is_ok_and(|m| m.is_dir());
    if real && let Err(e) = std::fs::remove_dir_all(dir) {
        tracing::warn!("learn: couldn't remove what the downloader left: {e}");
    }
}

/// **Forget this video**: what was learned only from it goes; the file stays.
#[tauri::command]
pub async fn learn_forget(id: i64) -> Result<(), String> {
    off(move || {
        if running().as_ref().is_some_and(|r| r.id == id) {
            return Err("Stop it first, then forget the video.".into());
        }
        knowledge::learn_forget(id)
    })
    .await
}

/// The Learn page's links: `folder` opens the Learning videos folder; `studio` and `takeout` open
/// the pages where you download your own YouTube videos (YouTube Studio's Download button, Google
/// Takeout for all of them). Only these fixed addresses.
#[tauri::command(async)]
pub fn learn_open(what: String) -> Result<(), String> {
    let url = match what.as_str() {
        "folder" => {
            crate::open_folder(Settings::load().unwrap_or_default().general.learn_dir());
            return Ok(());
        }
        "studio" => "https://studio.youtube.com/",
        "takeout" => "https://takeout.google.com/",
        _ => return Err("That link isn't available.".into()),
    };
    // explorer.exe opens a web address in the default browser, without a console window.
    std::process::Command::new(crate::windows_dir().join("explorer.exe")).arg(url).spawn().map(drop).map_err(|e| {
        tracing::warn!("learn: {what} couldn't open: {e}");
        "Windows couldn't open your web browser.".to_owned()
    })
}
