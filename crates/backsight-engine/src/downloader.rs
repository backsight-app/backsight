//! One download from a link (ADR 0024): yt-dlp reads the video's details, downloads its picture
//! and sound into a work folder (kept between tries, so Try again goes on where it stopped), and
//! Backsight joins them into one MP4 in the Learning videos folder, through a `.part` file.

use crate::{
    download::{self, Fault, Info},
    tools,
};
use std::{
    collections::BTreeMap,
    fs,
    io::{BufRead, BufReader, Read},
    os::windows::process::CommandExt,
    path::{Path, PathBuf},
    process::{Child, Command, Stdio},
    sync::{
        Arc,
        atomic::{AtomicBool, AtomicU64, Ordering::Relaxed},
    },
    time::{Duration, Instant},
};

const BELOW_NORMAL_PRIORITY_CLASS: u32 = 0x4000;
/// A download with no progress for this long is stopped (a stuck connection).
const STALL: Duration = Duration::from_secs(5 * 60);
/// yt-dlp's line naming a finished file.
const FILE: &str = "BSF ";

/// How far a download is, for the Learn page.
#[derive(Debug, Clone, Default, PartialEq, serde::Serialize)]
pub struct Live {
    /// "Getting ready", "Downloading" or "Joining".
    pub phase: &'static str,
    /// 0 to 100, when the size is known.
    pub percent: Option<u8>,
    pub bytes_per_s: Option<u64>,
    pub seconds_left: Option<u64>,
}

/// Why a download ended without a video.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Stop {
    /// The user stopped it (or a recording started, or Backsight is quitting).
    Asked,
    Failed(String),
}

/// The work folder of download `key` in `folder` (kept until the video is joined).
pub fn work_dir(folder: &Path, key: i64) -> PathBuf {
    folder.join(".downloading").join(key.to_string())
}

/// yt-dlp's own temporary files (its one-file exe unpacks itself there each run) for run `n`:
/// a folder of Backsight's, emptied after the run, since a killed run can't clean up.
fn temp_dir(tools: &Path) -> PathBuf {
    static RUN: AtomicU64 = AtomicU64::new(0);
    let n = RUN.fetch_add(1, Relaxed);
    if n == 0 {
        // A Backsight that crashed or was shut down mid-download left its runs' folders.
        let mine = format!("{}-", std::process::id());
        for e in fs::read_dir(tools.join("temp")).into_iter().flatten().flatten() {
            if !e.file_name().to_string_lossy().starts_with(&mine) {
                let _ = fs::remove_dir_all(e.path());
            }
        }
    }
    tools.join("temp").join(format!("{}-{n}", std::process::id()))
}

/// Deletes download `key`'s work folder in `folder`, and `.downloading` once nothing else is in it.
pub fn drop_work(folder: &Path, key: i64) {
    let work = work_dir(folder, key);
    // A link or junction put in its place would point the delete at another folder.
    let linked = |p: &Path| fs::symlink_metadata(p).is_ok_and(|m| m.file_type().is_symlink());
    if work.parent().is_some_and(linked) || linked(&work) {
        tracing::warn!("downloader: a work folder is a link; left as it is");
        return;
    }
    let _ = fs::remove_dir_all(&work);
    // Only empty: another download's work stays.
    let _ = work.parent().map(fs::remove_dir);
}

/// Starts a tool hidden and below normal priority in a job of its own (ended with Backsight).
fn start(exe: &Path, args: &[&std::ffi::OsStr], temp: &Path) -> std::io::Result<(Child, Option<crate::job::Tree>)> {
    fs::create_dir_all(temp)?;
    let child = Command::new(exe)
        .args(args)
        .env("PYTHONUTF8", "1")
        .env("TEMP", temp)
        .env("TMP", temp)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .creation_flags(BELOW_NORMAL_PRIORITY_CLASS | tools::CREATE_NO_WINDOW)
        .spawn()?;
    let tree = crate::job::Tree::new(&child);
    if tree.is_none() {
        crate::job::kill_on_exit(&child);
    }
    Ok((child, tree))
}

/// Kills `child` when `stop` is set or nothing came out for [`STALL`] (`last` in ms since `t0`);
/// returns once the child is gone. `stalled` says it was the stall.
fn watch(
    child: &Arc<std::sync::Mutex<Child>>,
    tree: Option<&crate::job::Tree>,
    stop: &AtomicBool,
    last: &AtomicU64,
    t0: Instant,
    stalled: &AtomicBool,
) {
    loop {
        std::thread::sleep(Duration::from_millis(200));
        let mut c = child.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        if c.try_wait().ok().flatten().is_some() {
            return;
        }
        let quiet = t0.elapsed().saturating_sub(Duration::from_millis(last.load(Relaxed)));
        if stop.load(Relaxed) || quiet > STALL {
            stalled.store(!stop.load(Relaxed), Relaxed);
            // The whole tree: yt-dlp's worker process holds the output open and keeps downloading.
            tree.inspect(|t| t.kill());
            let _ = c.kill();
            let _ = c.wait();
            return;
        }
    }
}

/// Runs yt-dlp with `args`, giving each stdout line to `line`; its stderr (for [`download::fault`])
/// when it fails.
fn yt_dlp(args: &[&std::ffi::OsStr], stop: &AtomicBool, line: &mut dyn FnMut(&str)) -> Result<(), Stop> {
    let dir = tools::dir().ok_or_else(|| Stop::Failed(NO_TOOLS.into()))?;
    let temp = temp_dir(&dir);
    let started = start(&dir.join(tools::YT_DLP.exe), args, &temp);
    let (mut child, tree) = started.map_err(|e| {
        tracing::warn!("download: yt-dlp didn't start: {e}");
        Stop::Failed(NO_TOOLS.into())
    })?;
    let out = child.stdout.take().expect("piped");
    let mut err = child.stderr.take().expect("piped");
    // As bytes: yt-dlp writes its errors in the Windows code page even with PYTHONUTF8 (a curly
    // quote in "you're not a bot" is 0x92), and one bad byte would lose the whole text.
    // At most 1 MB kept; the rest is read and dropped, so yt-dlp never waits on a full pipe.
    let errors = std::thread::spawn(move || {
        let mut b = Vec::new();
        let _ = (&mut err).take(1 << 20).read_to_end(&mut b);
        let _ = std::io::copy(&mut err, &mut std::io::sink());
        String::from_utf8_lossy(&b).into_owned()
    });
    let child = Arc::new(std::sync::Mutex::new(child));
    let (t0, last, stalled) = (Instant::now(), Arc::new(AtomicU64::new(0)), AtomicBool::new(false));
    std::thread::scope(|s| {
        s.spawn(|| watch(&child, tree.as_ref(), stop, &last, t0, &stalled));
        // As bytes: one line that isn't UTF-8 mustn't stop the reading (and yt-dlp with it).
        // At most OUTPUT_MOST in all (one video's details, or hours of progress lines): a page that
        // makes it print without end stalls it instead, and the stall check ends it.
        for l in BufReader::new(out.take(OUTPUT_MOST)).split(b'\n').map_while(Result::ok) {
            last.store(t0.elapsed().as_millis() as u64, Relaxed);
            line(String::from_utf8_lossy(&l).trim_end());
        }
    });
    let status = child.lock().unwrap_or_else(std::sync::PoisonError::into_inner).wait();
    let stderr = errors.join().unwrap_or_default();
    drop(tree);
    // A killed job's processes end a moment later and hold their files until then.
    for _ in 0..20 {
        if fs::remove_dir_all(&temp).is_ok() || !temp.exists() {
            break;
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    if stop.load(Relaxed) {
        return Err(Stop::Asked);
    }
    if stalled.load(Relaxed) {
        return Err(Stop::Failed(STALLED.into()));
    }
    match status {
        Ok(s) if s.success() => Ok(()),
        other => {
            tracing::warn!("download: yt-dlp ended {other:?}: {}", stderr.trim());
            Err(Stop::Failed(stderr))
        }
    }
}

/// The user's own yt-dlp settings and plugins (an archive that skips videos, cookies that sign in,
/// commands to run) stay out of Backsight's downloads.
const IGNORE_CONFIG: &str = "--ignore-config";
const NO_PLUGINS: &str = "--no-plugin-dirs";
const NO_TOOLS: &str = "The downloader is missing. Press Get the downloader and try again.";
const STALLED: &str = "The download stopped moving. Try again.";
const OUTPUT_MOST: u64 = 64 << 20;

/// What [`yt_dlp`]'s failure `text` (its stderr, or one of Backsight's own messages) means.
fn fault(text: &str) -> Fault {
    match text {
        NO_TOOLS | STALLED => Fault { message: if text == NO_TOOLS { NO_TOOLS } else { STALLED }, outdated: false },
        _ => download::fault(text),
    }
}

/// yt-dlp's details of `url`, retried once with a newer yt-dlp when an old one may be the cause.
pub fn details(url: &str, stop: &AtomicBool) -> Result<(Info, String), Stop> {
    tools::update(false, stop);
    let mut retried = false;
    loop {
        let mut json = String::new();
        let args =
            ["-J", IGNORE_CONFIG, NO_PLUGINS, "--no-playlist", "--no-warnings", "--", url].map(std::ffi::OsStr::new);
        match yt_dlp(&args, stop, &mut |l| json.push_str(l)) {
            Ok(()) => {
                let info = download::info(&json).ok_or_else(|| {
                    tracing::warn!("download: yt-dlp's details of {url} weren't one video");
                    Stop::Failed(download::UNKNOWN.into())
                })?;
                if let Some(f) = download::live_fault(&info.live) {
                    return Err(Stop::Failed(f.message.into()));
                }
                return Ok((info, json));
            }
            Err(Stop::Failed(stderr)) => {
                let Fault { message, outdated } = fault(&stderr);
                if outdated && !retried {
                    retried = true;
                    tools::update(true, stop);
                    continue;
                }
                return Err(Stop::Failed(message.into()));
            }
            Err(e) => return Err(e),
        }
    }
}

/// Downloads the video `info` (its details `json` as yt-dlp gave them) into `folder`, reporting
/// how far it is, and returns the joined MP4.
pub fn fetch(
    info: &Info,
    json: &str,
    folder: &Path,
    key: i64,
    stop: &AtomicBool,
    report: &mut dyn FnMut(Live),
) -> Result<PathBuf, Stop> {
    let cant_save = |e: &dyn std::fmt::Display| {
        tracing::warn!("download: can't write in {}: {e}", folder.display());
        Stop::Failed(format!(
            "Backsight couldn't save the video in {}. Check that the drive has free space and try again.",
            folder.display()
        ))
    };
    let work = work_dir(folder, key);
    fs::create_dir_all(&work).map_err(|e| cant_save(&e))?;
    let details = work.join("info.json");
    fs::write(&details, json).map_err(|e| cant_save(&e))?;
    report(Live { phase: "Downloading", ..Live::default() });
    let mut files = Vec::new();
    let mut done: BTreeMap<String, (u64, Option<u64>)> = BTreeMap::new();
    let streams = info.formats.split(',').count();
    let os = |s: &str| std::ffi::OsString::from(s);
    // Named by the video too: a work folder left by a forgotten download can't lend its files.
    let id: String = info.id.chars().filter(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_')).collect();
    let name = format!("{id}.%(format_id)s.%(ext)s");
    let args = [
        os(IGNORE_CONFIG),
        os(NO_PLUGINS),
        os("--load-info-json"),
        details.clone().into_os_string(),
        os("-f"),
        os(&info.formats),
        os("--newline"),
        os("--progress"),
        os("--no-warnings"),
        os("--no-playlist"),
        os("--no-mtime"),
        os("--windows-filenames"),
        os("--paths"),
        work.clone().into_os_string(),
        os("--paths"),
        std::ffi::OsString::from(format!("temp:{}", work.display())),
        os("-o"),
        os(&name),
        os("--progress-template"),
        os(download::PROGRESS_TEMPLATE),
        os("--print"),
        // The name in the work folder, not the whole path (which may not come out as UTF-8).
        os(&format!("after_move:BSF {name}")),
    ];
    let args: Vec<&std::ffi::OsStr> = args.iter().map(|a| a.as_os_str()).collect();
    let mut last_report = Instant::now() - Duration::from_secs(1);
    let mut retried = false;
    let ran = loop {
        files.clear();
        let ran = yt_dlp(&args, stop, &mut |l| {
            if let Some(p) = download::progress(l) {
                done.insert(p.format.clone(), (p.done, p.total));
                if last_report.elapsed() >= Duration::from_millis(500) || p.finished {
                    last_report = Instant::now();
                    let got: u64 = done.values().map(|(d, _)| d).sum();
                    // The size the site gave for both, else what is known so far (the sound's size is
                    // only known once it starts: counted as a share of the streams seen).
                    let total = info.bytes.or_else(|| {
                        let known: u64 = done.values().filter_map(|(_, t)| *t).sum();
                        (known > 0).then(|| known * streams.max(done.len()) as u64 / done.len() as u64)
                    });
                    let percent = total.filter(|&t| t > 0).map(|t| (got.saturating_mul(100) / t).min(99) as u8);
                    report(Live {
                        phase: "Downloading",
                        percent,
                        bytes_per_s: p.speed.map(|s| s as u64),
                        seconds_left: p.seconds_left,
                    });
                }
            } else if let Some(f) = l.strip_prefix(FILE) {
                files.push(work.join(f));
            }
        });
        match ran {
            // A site that changed often still gives the details and refuses the streams.
            Err(Stop::Failed(text)) if fault(&text).outdated && !retried => {
                retried = true;
                tools::update(true, stop);
            }
            ran => break ran,
        }
    };
    match ran {
        Err(Stop::Failed(text)) => return Err(Stop::Failed(fault(&text).message.into())),
        other => other?,
    }
    files.retain(|f| f.is_file());
    if files.is_empty() {
        tracing::warn!("download: yt-dlp named no file it downloaded");
        return Err(Stop::Failed(download::UNKNOWN.into()));
    }
    report(Live { phase: "Joining", percent: Some(99), ..Live::default() });
    let name = download::file_name(&info.title, &info.id);
    let target = folder.join(&name);
    let part = folder.join(format!("{name}.part"));
    let inputs: Vec<&Path> = files.iter().map(PathBuf::as_path).collect();
    let joined = crate::media_child::join(&inputs, &part, stop);
    if let Ok(skipped) = &joined
        && !skipped.is_empty()
    {
        tracing::warn!("download: joining {inputs:?} left out {skipped:?}");
    }
    if let Err(e) = joined {
        let _ = fs::remove_file(&part);
        if stop.load(Relaxed) {
            return Err(Stop::Asked);
        }
        if e.starts_with(backsight_encode::remux::CANT_WRITE) {
            return Err(cant_save(&e));
        }
        tracing::warn!("download: joining {inputs:?} failed: {e}");
        return Err(Stop::Failed("The video arrived but Backsight can't read it. Try another link.".into()));
    }
    let path = backsight_encode::fsutil::publish(&part, &target).map_err(|e| {
        let _ = fs::remove_file(&part);
        cant_save(&e)
    })?;
    // The streams are joined: the work folder goes.
    drop_work(folder, key);
    Ok(path)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A real download (the plan's test video, at 144p to stay small: about 13 MB), joined and
    /// probed. Gets the tools first. Run by hand.
    #[test]
    #[ignore = "downloads from GitHub and YouTube"]
    fn a_link_is_downloaded_and_joined() {
        let _one = tools::tests::NET.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        let no = AtomicBool::new(false);
        if !tools::installed(&tools::dir().unwrap()) {
            tools::install(&mut |_, _| {}, &no).unwrap();
        }
        let (mut info, json) = details("https://www.youtube.com/watch?v=RvKwNAgp9sE", &no).unwrap();
        assert!(info.title.contains("VALORANT"), "{}", info.title);
        assert_eq!(info.formats, "299,140", "1080p H.264 and AAC");
        let folder = tempfile::tempdir().unwrap();
        // Stop ends yt-dlp's worker too (it holds the output open: fetch returns only once it's gone).
        let stop = AtomicBool::new(false);
        let stopped = std::thread::scope(|s| {
            let run = s.spawn(|| fetch(&info, &json, folder.path(), 8, &stop, &mut |_| {}));
            std::thread::sleep(Duration::from_secs(6));
            let t0 = Instant::now();
            stop.store(true, Relaxed);
            (run.join().unwrap(), t0.elapsed())
        });
        assert_eq!(stopped.0, Err(Stop::Asked));
        assert!(stopped.1 < Duration::from_secs(3), "stopped in {:?}", stopped.1);
        let temp = tools::dir().unwrap().join("temp");
        assert!(fs::read_dir(&temp).map_or(true, |mut d| d.next().is_none()), "yt-dlp's own files went");
        info.formats = "160,139".into();
        let mut seen = Vec::new();
        let path = fetch(&info, &json, folder.path(), 7, &no, &mut |l| seen.push(l)).unwrap();
        assert!(path.file_name().unwrap().to_string_lossy().ends_with("[RvKwNAgp9sE].mp4"), "{path:?}");
        let m = backsight_encode::media::probe(&path).unwrap();
        assert_eq!((m.video_codec.as_deref(), m.height), (Some("h264"), Some(144)));
        assert!(m.duration_ms.unwrap().abs_diff(633_000) < 2_000, "{m:?}");
        assert!(seen.iter().any(|l| l.percent.is_some_and(|p| p > 0)), "progress was reported");
        assert!(!work_dir(folder.path(), 7).exists(), "the work folder went");
        assert!(work_dir(folder.path(), 8).exists(), "the stopped one's stays for Try again");
        drop_work(folder.path(), 8);
        assert!(!folder.path().join(".downloading").exists(), "and .downloading once empty");
        let bad = details("https://www.youtube.com/watch?v=aaaaaaaaaaa", &no).unwrap_err();
        assert_eq!(bad, Stop::Failed("This video can't be found. Check the link.".into()));
        let _ = tools::remove();
    }
}
