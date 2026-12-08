//! The highlights sheet's default titles: the first words said in each pick, read by one process at
//! a time per video, never while you record (a recording starting stops it), stopped when the sheet
//! closes.

use backsight_engine::{highlights::same_video, titles};
use std::{
    path::{Path, PathBuf},
    process::Child,
    sync::{
        Mutex, MutexGuard, PoisonError,
        atomic::{AtomicU64, Ordering::Relaxed},
    },
    time::Duration,
};
use tauri::{AppHandle, Manager};

/// Each asked-for read: its video, its id and, once started, its process.
static RUNNING: Mutex<Vec<(PathBuf, u64, Option<Child>)>> = Mutex::new(Vec::new());
static NEXT: AtomicU64 = AtomicU64::new(0);

fn running() -> MutexGuard<'static, Vec<(PathBuf, u64, Option<Child>)>> {
    RUNNING.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Recording, the PC falling behind or quitting: wait (the rule shorts and finding follow).
fn busy(app: &AppHandle) -> bool {
    let engine = app.state::<crate::Engine>();
    engine.quitting.load(Relaxed) || engine.recording.load(Relaxed) || crate::setup::overload_status().is_some()
}

/// Ends the read `id` (or every read of `video`): kills its process, takes it off the list.
fn stop(video: Option<&Path>, id: Option<u64>) {
    running().retain_mut(|(v, i, child)| {
        let hit = Some(*i) == id || video.is_some_and(|p| same_video(v, p));
        if let (true, Some(c)) = (hit, child.as_mut()) {
            let _ = c.kill();
            let _ = c.wait();
        }
        !hit
    });
}

/// The title for each pick (`[start_ms, end_ms]`) of `path`, `None` where nothing is said.
/// An error when captions can't run, or the read was stopped (a recording, the sheet closing, a
/// newer read of the same video), so the sheet can try again next time.
#[tauri::command]
pub async fn first_words(app: AppHandle, path: String, ranges: Vec<(u64, u64)>) -> Result<Vec<Option<String>>, String> {
    let exe = std::env::current_exe().map_err(|e| e.to_string())?;
    tauri::async_runtime::spawn_blocking(move || {
        if ranges.is_empty() || !titles::possible() {
            return Ok(vec![None; ranges.len()]);
        }
        let video = PathBuf::from(&path);
        backsight_engine::library::picked_file(&video)?;
        let language =
            backsight_config::Settings::load().map(|s| s.audio.captions_language).unwrap_or_else(|_| "auto".into());
        let id = NEXT.fetch_add(1, Relaxed);
        stop(Some(&video), None); // one at a time per video
        running().push((video.clone(), id, None));
        let listed = || running().iter().any(|(_, i, _)| *i == id);
        while busy(&app) {
            if !listed() || app.state::<crate::Engine>().quitting.load(Relaxed) {
                stop(None, Some(id));
                return Err("stopped".to_owned());
            }
            std::thread::sleep(Duration::from_secs(1));
        }
        let mut child = titles::spawn(&exe, &video, &ranges, &language).map_err(|e| {
            stop(None, Some(id));
            tracing::warn!("titles: can't start the words process: {e}");
            e.to_string()
        })?;
        let stdout = child.stdout.take().expect("piped");
        {
            let mut r = running();
            match r.iter_mut().find(|(_, i, _)| *i == id) {
                Some(slot) => slot.2 = Some(child),
                None => {
                    // Stopped while it started.
                    let _ = child.kill();
                    let _ = child.wait();
                    return Err("stopped".to_owned());
                }
            }
        }
        // A recording starting stops it at once.
        let watch = app.clone();
        std::thread::spawn(move || {
            while running().iter().any(|(_, i, _)| *i == id) {
                if busy(&watch) {
                    stop(None, Some(id));
                }
                std::thread::sleep(Duration::from_millis(300));
            }
        });
        let titles = titles::answer(stdout, ranges.len());
        let finished = {
            let mut r = running();
            let mine = r.iter().position(|(_, i, _)| *i == id).map(|k| r.remove(k));
            mine.and_then(|(_, _, c)| c).is_some_and(|mut c| c.wait().is_ok_and(|s| s.success()))
        };
        if finished { Ok(titles) } else { Err("stopped".to_owned()) }
    })
    .await
    .map_err(|e| e.to_string())?
}

/// Stops reading the first words of `path` (the sheet closed).
#[tauri::command]
pub fn stop_first_words(path: String) {
    stop(Some(Path::new(&path)), None);
}
