//! Reading video files Backsight didn't make (the Library's files, downloads) in a process of its
//! own (`backsight.exe --media <job> …`): FFmpeg reading a damaged or crafted file can crash, and
//! inside the app that would end a recording and lose the replay buffer. The answer is one line,
//! `OK <json>` or `ERR <message>`; a helper that crashes or hangs is an error, never the app's.

use backsight_encode::media::{self, MediaInfo};
use std::{
    io::{Read, Write},
    path::{Path, PathBuf},
    process::{Command, Stdio},
    sync::atomic::{AtomicBool, Ordering::Relaxed},
    time::{Duration, Instant},
};

/// The start mode that runs one job.
pub const CHILD_FLAG: &str = "--media";
/// Said when the helper crashed or gave no answer: the file's fault.
const NO_ANSWER: &str = "the file stopped FFmpeg";
/// Starts the errors that are the helper's and not the file's (a busy PC, a failed start).
const HELPER: &str = "media helper ";

/// Whether error `e` came from the helper itself, so the file may well read fine next time.
pub fn not_the_file(e: &str) -> bool {
    e.starts_with(HELPER)
}

/// Length, size, codec and sound tracks of `path`.
pub fn probe(path: &Path) -> Result<MediaInfo, String> {
    let json = run(&["probe".as_ref(), path.as_os_str()], None, Duration::from_secs(30))?;
    serde_json::from_str(&json).map_err(|e| e.to_string())
}

/// A JPEG of `src` at `at_ms` (`None`: the Library's usual moment) in `dst`.
pub fn thumbnail_at(src: &Path, dst: &Path, at_ms: Option<u64>) -> Result<(), String> {
    let at = at_ms.map_or("-".to_owned(), |ms| ms.to_string());
    run(&["still".as_ref(), src.as_os_str(), dst.as_os_str(), at.as_ref()], None, Duration::from_secs(30)).map(drop)
}

/// The Library's hover preview of `src` in `dst`.
pub fn preview(src: &Path, dst: &Path) -> Result<(), String> {
    run(&["preview".as_ref(), src.as_os_str(), dst.as_os_str()], None, Duration::from_secs(120)).map(drop)
}

/// Joins `inputs` into one MP4 at `output` (see `remux::join`); `stop` ends it. Returns the
/// streams left out.
pub fn join(inputs: &[&Path], output: &Path, stop: &AtomicBool) -> Result<Vec<String>, String> {
    let mut args = vec!["join".as_ref(), output.as_os_str()];
    args.extend(inputs.iter().map(|p| p.as_os_str()));
    // As long as copying a long video to a slow drive takes; `stop` is the real limit.
    let json = run(&args, Some(stop), Duration::from_secs(3 * 3600))?;
    serde_json::from_str(&json).map_err(|e| e.to_string())
}

/// Runs one job in a helper and returns its answer. Inside a test program (not `backsight.exe`)
/// the job runs here, as there is no app to start.
fn run(args: &[&std::ffi::OsStr], stop: Option<&AtomicBool>, limit: Duration) -> Result<String, String> {
    let exe = std::env::current_exe().map_err(|e| e.to_string())?;
    if !exe.file_stem().is_some_and(|s| s.eq_ignore_ascii_case("backsight")) {
        let args: Vec<PathBuf> = args.iter().map(PathBuf::from).collect();
        return job(&args, stop);
    }
    use std::os::windows::process::CommandExt;
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    let mut child = Command::new(&exe)
        .arg(CHILD_FLAG)
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .creation_flags(CREATE_NO_WINDOW)
        .spawn()
        .map_err(|e| format!("{HELPER}didn't start: {e}"))?;
    crate::job::kill_on_exit(&child);
    let mut out = child.stdout.take().expect("piped");
    // The answer is one short line; anything longer is cut, not waited on.
    let reader = std::thread::spawn(move || {
        let mut text = String::new();
        let _ = out.by_ref().take(1 << 20).read_to_string(&mut text);
        let _ = std::io::copy(&mut out, &mut std::io::sink());
        text
    });
    let started = Instant::now();
    let ended = loop {
        match child.try_wait() {
            Ok(Some(status)) => break Some(status),
            Ok(None) if stop.is_some_and(|s| s.load(Relaxed)) || started.elapsed() > limit => {
                let _ = child.kill();
                let _ = child.wait();
                break None;
            }
            Ok(None) => std::thread::sleep(Duration::from_millis(20)),
            Err(e) => return Err(e.to_string()),
        }
    };
    let text = reader.join().unwrap_or_default();
    if ended.is_none() {
        return Err(if stop.is_some_and(|s| s.load(Relaxed)) {
            format!("{HELPER}stopped")
        } else {
            format!("{HELPER}took too long")
        });
    }
    answer(&text)
}

/// The helper's answer line read back.
fn answer(text: &str) -> Result<String, String> {
    let line = text.lines().next().unwrap_or("");
    if let Some(json) = line.strip_prefix("OK ") {
        Ok(json.to_owned())
    } else if let Some(e) = line.strip_prefix("ERR ") {
        Err(e.to_owned())
    } else {
        Err(NO_ANSWER.into())
    }
}

/// Does one job, its answer as JSON.
fn job(args: &[PathBuf], stop: Option<&AtomicBool>) -> Result<String, String> {
    let json = |v: serde_json::Value| Ok(v.to_string());
    match args {
        [op, src] if op.as_os_str() == "probe" => {
            json(serde_json::to_value(media::probe(src)?).map_err(|e| e.to_string())?)
        }
        [op, src, dst, at] if op.as_os_str() == "still" => {
            let at_ms = at.to_str().and_then(|a| a.parse().ok());
            media::thumbnail_at(src, dst, at_ms)?;
            json(serde_json::Value::Null)
        }
        [op, src, dst] if op.as_os_str() == "preview" => {
            media::preview(src, dst)?;
            json(serde_json::Value::Null)
        }
        [op, output, inputs @ ..] if op.as_os_str() == "join" && !inputs.is_empty() => {
            let inputs: Vec<&Path> = inputs.iter().map(PathBuf::as_path).collect();
            let copied = backsight_encode::remux::join(&inputs, output, stop)?;
            json(serde_json::json!(copied.skipped))
        }
        _ => Err("unknown media job".into()),
    }
}

/// `backsight.exe --media <job> …`: prints `OK <json>` or `ERR <message>`. Returns the exit code.
pub fn child_process() -> i32 {
    let args: Vec<PathBuf> = std::env::args_os().skip(2).map(PathBuf::from).collect();
    let result = job(&args, None);
    let line = match &result {
        Ok(json) => format!("OK {json}"),
        Err(e) => format!("ERR {}", e.replace(['\r', '\n'], " ")),
    };
    let _ = writeln!(std::io::stdout().lock(), "{line}");
    i32::from(result.is_err())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn answers_are_read_and_a_crash_is_an_error() {
        assert_eq!(answer("OK {\"a\":1}\n"), Ok("{\"a\":1}".into()));
        assert_eq!(answer("ERR can't write: full\n"), Err("can't write: full".into()));
        assert_eq!(answer(""), Err(NO_ANSWER.into()), "a helper that crashed says nothing");
        assert_eq!(answer("garbage"), Err(NO_ANSWER.into()));
        assert_eq!(job(&["dance".into()], None), Err("unknown media job".into()));
        assert!(not_the_file(&format!("{HELPER}took too long")) && !not_the_file(NO_ANSWER));
    }
}
