//! The captions download for the Audio page (ADR 0016): status, download with progress, stop,
//! remove; and the queue that captions saved clips, each in its own process (`backsight-captions`).

use backsight_captions::{Job, Outcome, Queue, model};
use backsight_config::Settings;
use serde::Serialize;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};
use std::sync::{Mutex, OnceLock, PoisonError, mpsc};
use tauri::{AppHandle, Emitter, Manager};

static QUEUE: OnceLock<Queue> = OnceLock::new();

/// Starts the captions queue, once, at app start.
pub fn start(app: &AppHandle) {
    let exe = match std::env::current_exe() {
        Ok(exe) => exe,
        Err(e) => return tracing::warn!("captions are off: Backsight can't find its own program file: {e}"),
    };
    let app = app.clone();
    QUEUE.get_or_init(|| {
        Queue::start(
            // In the job too: quitting can end Backsight before the queue's next poll kills it.
            move |job| {
                backsight_captions::command(&exe, job).spawn().inspect(|c| _ = backsight_engine::kill_on_exit(c))
            },
            move |job, outcome| {
                match &outcome {
                    Outcome::Failed(e) => {
                        tracing::warn!("captions for {} failed: {e}", job.clip.display());
                        // Quitting kills the running job; that is no failure to tell about.
                        if !app.state::<crate::Engine>().quitting.load(Relaxed) {
                            crate::notify(&app, "Couldn't make captions", e);
                        }
                    }
                    other => tracing::info!("captions for {}: {other:?}", job.clip.display()),
                }
                // A job killed by quitting stays pending, for the next start.
                if !(matches!(outcome, Outcome::Failed(_)) && app.state::<crate::Engine>().quitting.load(Relaxed)) {
                    mark_pending(&job.clip, false);
                }
                let _ = app.emit("library-changed", ());
                let mut waiting = WAITING.lock().unwrap_or_else(PoisonError::into_inner);
                waiting.retain(|(clip, tx)| clip != &job.clip || tx.send(outcome.clone()).is_err());
            },
        )
    });
    // Clips whose captions quitting or a crash cut off. Off the main thread: checking clips on a
    // network drive that's gone can take seconds each.
    std::thread::spawn(|| {
        let (Some(queue), Some(list), Ok(settings)) = (QUEUE.get(), pending_path(), Settings::load()) else { return };
        let _one = PENDING.lock().unwrap_or_else(PoisonError::into_inner);
        let clips = to_requeue(&std::fs::read_to_string(&list).unwrap_or_default());
        for clip in &clips {
            if let Some(job) = job(clip, &settings) {
                queue.push(job);
            }
        }
        write_pending(&list, &clips.iter().filter_map(|c| c.to_str()).map(|c| format!("{c}\n")).collect::<String>());
    });
}

/// Clips whose captions were asked for and aren't made yet: quitting or a crash drops the queue's
/// jobs, so the next start queues these again. One path a line, newest last, in app data (never
/// next to the clips). A clip leaves it with its job's outcome, also "nobody talked".
// shortcut: its own small list, as the engine's job records (`vertical::edit_at`) are crate-private;
// move to those if they are shared.
fn pending_path() -> Option<PathBuf> {
    backsight_config::app_dir().ok().map(|d| d.join("captions-pending.txt"))
}

/// The pending list keeps at most this many clips, the newest.
const PENDING_MAX: usize = 20;
static PENDING: Mutex<()> = Mutex::new(());

/// The pending list `list` with `clip` added at the end (`add`) or taken out.
fn edited(list: &str, clip: &Path, add: bool) -> String {
    let mut clips: Vec<&str> = list.lines().filter(|l| !l.trim().is_empty() && Path::new(l) != clip).collect();
    // A path that isn't Unicode can't be written as text; such a clip just isn't resumed.
    clips.extend(clip.to_str().filter(|_| add));
    clips[clips.len().saturating_sub(PENDING_MAX)..].iter().map(|c| format!("{c}\n")).collect()
}

/// The clips of the pending list `list` to caption again: still there, still without captions.
fn to_requeue(list: &str) -> Vec<PathBuf> {
    list.lines()
        .filter(|l| !l.trim().is_empty())
        .map(PathBuf::from)
        .filter(|c| c.is_file() && !backsight_captions::captions_path(c).exists())
        .collect()
}

fn mark_pending(clip: &Path, add: bool) {
    let Some(list) = pending_path() else { return };
    let _one = PENDING.lock().unwrap_or_else(PoisonError::into_inner);
    let was = std::fs::read_to_string(&list).unwrap_or_default();
    let now = edited(&was, clip, add);
    if now != was {
        write_pending(&list, &now);
    }
}

/// Saves the pending list whole or not at all (a temporary file, then renamed over it).
fn write_pending(list: &Path, text: &str) {
    let part = list.with_extension("txt.part");
    if let Err(e) = std::fs::write(&part, text).and_then(|()| std::fs::rename(&part, list)) {
        tracing::warn!("captions: can't save {}: {e}", list.display());
    }
}

/// Vertical jobs waiting for their clip's captions, to burn them in.
static WAITING: Mutex<Vec<(PathBuf, mpsc::Sender<Outcome>)>> = Mutex::new(Vec::new());

/// Kills a running captions process; at quit.
pub fn stop() {
    if let Some(queue) = QUEUE.get() {
        queue.stop();
    }
}

/// Whether saved clips are waiting for their captions or being captioned.
pub fn busy() -> bool {
    QUEUE.get().is_some_and(Queue::busy)
}

/// The captions job for `clip` when the setting is on and the models are there.
fn job(clip: &Path, settings: &Settings) -> Option<Job> {
    let a = &settings.audio;
    // No sound recorded: nothing to caption, and the job would only fail.
    if !a.captions
        || !(a.desktop || a.microphone)
        || !backsight_captions::cpu_supported()
        || !model::dir().is_ok_and(|d| model::installed(&d))
    {
        return None;
    }
    // The microphone is the last track with separate tracks; otherwise the first track, the mix.
    let track = if a.separate_tracks && a.microphone { None } else { Some(0) };
    Some(Job { clip: clip.to_path_buf(), track, language: a.captions_language.clone() })
}

/// Captions `clip` in the background when the setting is on and the models are there.
pub fn after_save(clip: &Path, settings: &Settings) {
    if let (Some(job), Some(queue)) = (job(clip, settings), QUEUE.get()) {
        // Before the push, so the job's outcome always comes after.
        mark_pending(clip, true);
        queue.push(job);
    }
}

/// The captions of `clip` for its vertical clip, when the setting is on: the file already there
/// (a job resumed at start), or made now in the queue and waited for. `None` if nobody talked or
/// they couldn't be made (the queue tells the user then).
pub fn wait_for(clip: &Path, settings: &Settings) -> Option<PathBuf> {
    let (job, queue) = (job(clip, settings)?, QUEUE.get()?);
    let srt = backsight_captions::captions_path(clip);
    if srt.is_file() {
        return Some(srt);
    }
    let (tx, rx) = mpsc::channel();
    WAITING.lock().unwrap_or_else(PoisonError::into_inner).push((clip.to_path_buf(), tx));
    if !queue.push(job) {
        WAITING.lock().unwrap_or_else(PoisonError::into_inner).retain(|(c, _)| c != clip);
        return None;
    }
    // Quitting drops the queue's waiting jobs; this thread then waits until the process ends.
    match rx.recv() {
        Ok(Outcome::Written(path)) => Some(path),
        Ok(Outcome::AlreadyThere) => Some(srt),
        _ => None,
    }
}

static DOWNLOADING: AtomicBool = AtomicBool::new(false);
static STOP: AtomicBool = AtomicBool::new(false);

#[derive(Serialize)]
pub struct Status {
    /// Both model files are there.
    installed: bool,
    /// A download is running (the window may have been closed and opened since it started).
    downloading: bool,
    /// The CPU can run them (AVX2); captions stay off when it can't.
    cpu_supported: bool,
    download_bytes: u64,
    /// The optional bigger models are there ("Better captions", "Best for shorts").
    better: bool,
    best: bool,
    better_bytes: u64,
    best_bytes: u64,
}

/// The files a download fetches: the standard pair, or one of the optional bigger models.
fn files(extra: Option<&str>) -> Result<&'static [model::ModelFile], String> {
    match extra {
        None => Ok(&model::FILES),
        Some("better") => Ok(std::slice::from_ref(&model::BETTER)),
        Some("best") => Ok(std::slice::from_ref(&model::BEST)),
        Some(other) => Err(format!("unknown captions download {other}")),
    }
}

/// The `captions-download` event: progress, then once `finished` (with `error` if it failed).
#[derive(Clone, Serialize)]
struct Progress {
    done: u64,
    total: u64,
    finished: bool,
    error: Option<String>,
}

#[tauri::command]
pub fn captions_status() -> Result<Status, String> {
    let dir = model::dir()?;
    Ok(Status {
        installed: model::installed(&dir),
        downloading: DOWNLOADING.load(Relaxed),
        cpu_supported: backsight_captions::cpu_supported(),
        download_bytes: model::download_size(&model::FILES),
        better: model::has(&dir, &model::BETTER),
        best: model::has(&dir, &model::BEST),
        better_bytes: model::BETTER.size,
        best_bytes: model::BEST.size,
    })
}

/// Starts the download (`extra`: "better" or "best", else the standard one) on its own thread and
/// returns; the page follows `captions-download`.
#[tauri::command]
pub fn download_captions(app: AppHandle, extra: Option<String>) -> Result<(), String> {
    let dir = model::dir()?;
    let files = files(extra.as_deref())?;
    if DOWNLOADING.swap(true, Relaxed) {
        return Ok(()); // already running: the page just follows it
    }
    STOP.store(false, Relaxed);
    std::thread::spawn(move || {
        let mut sent = 0;
        let result = model::download(
            &dir,
            files,
            |done, total| {
                // About every megabyte: enough for a smooth bar, few events.
                if done - sent >= 1 << 20 {
                    sent = done;
                    let _ = app.emit("captions-download", Progress { done, total, finished: false, error: None });
                }
            },
            &STOP,
        );
        DOWNLOADING.store(false, Relaxed);
        match &result {
            Ok(()) => tracing::info!("captions models downloaded to {}", dir.display()),
            Err(e) => tracing::warn!("captions download failed: {e}"),
        }
        let total = model::download_size(files);
        let done = if result.is_ok() { total } else { sent };
        let _ = app.emit("captions-download", Progress { done, total, finished: true, error: result.err() });
    });
    Ok(())
}

#[tauri::command]
pub fn stop_captions_download() {
    STOP.store(true, Relaxed);
}

/// Deletes the models (not any captions already made).
#[tauri::command]
pub fn remove_captions() -> Result<(), String> {
    if DOWNLOADING.load(Relaxed) {
        return Err("The captions download is still running. Stop it first.".into());
    }
    let dir = model::dir()?;
    model::remove(&dir).map_err(|e| {
        tracing::warn!("captions models not removed from {}: {e}", dir.display());
        format!(
            "Backsight couldn't remove captions from {}. Close other programs using it and try again.",
            dir.display()
        )
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pending_clips_are_kept_newest_last_and_bounded() {
        let a = Path::new(r"C:\Videos\a.mp4");
        let list = edited("", a, true);
        assert_eq!(list, "C:\\Videos\\a.mp4\n");
        assert_eq!(edited(&list, a, true), list, "never twice");
        assert_eq!(edited(&list, a, false), "");
        assert_eq!(edited(&list, Path::new(r"C:\Videos\b.mp4"), false), list, "another clip: unchanged");
        let mut many = String::new();
        for i in 0..PENDING_MAX + 5 {
            many = edited(&many, Path::new(&format!(r"C:\v\{i}.mp4")), true);
        }
        let lines: Vec<&str> = many.lines().collect();
        assert_eq!(lines.len(), PENDING_MAX);
        assert_eq!((lines[0], lines[PENDING_MAX - 1]), (r"C:\v\5.mp4", r"C:\v\24.mp4"), "the newest kept");
        assert_eq!(edited("x\r\n\n  \n", a, false), "x\n", "blank lines and CRLF dropped");
    }

    #[test]
    fn only_clips_still_there_without_captions_are_requeued() {
        let d = tempfile::tempdir().unwrap();
        let (waiting, captioned, gone) = (d.path().join("a.mp4"), d.path().join("b.mp4"), d.path().join("c.mp4"));
        std::fs::write(&waiting, b"").unwrap();
        std::fs::write(&captioned, b"").unwrap();
        std::fs::write(d.path().join("b.srt"), b"").unwrap();
        let list: String = [&waiting, &captioned, &gone].iter().map(|p| format!("{}\n", p.display())).collect();
        assert_eq!(to_requeue(&list), [waiting]);
        assert!(to_requeue("").is_empty());
    }
}
