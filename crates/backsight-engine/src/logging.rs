//! `tracing` logs to `%APPDATA%\Backsight\logs\backsight.log`. Each start begins a new file and
//! keeps the previous five runs' as `backsight.old.log` (the last one), `backsight.old.2.log` …
//! `backsight.old.5.log`, so timings of earlier runs are still there after a few restarts.
//! Lines are scrubbed like crash reports ([`crate::crash::scrub`]), so the log can be shared.

use std::{
    fs,
    io::{self, Write},
    path::{Path, PathBuf},
    sync::Mutex,
};

/// Earlier runs' logs kept.
const OLD_LOGS: usize = 5;
/// Logs of background jobs kept per kind (`highlights 2026-11-23 20.15.00.log`).
const JOB_LOGS: usize = 20;

/// Sends `tracing` output (info and above) to the log file. Call once at startup, after
/// [`crate::crash::install`] (its rules scrub the lines); returns the log folder.
pub fn init() -> io::Result<PathBuf> {
    let dir = backsight_config::app_dir().map_err(io::Error::other)?.join("logs");
    fs::create_dir_all(&dir)?;
    let path = dir.join("backsight.log");
    rotate(&dir);
    let file = fs::File::create(&path)?;
    tracing_subscriber::fmt()
        .with_writer(Mutex::new(Scrubbed(file)))
        .with_max_level(tracing::Level::INFO)
        .try_init()
        .map_err(io::Error::other)?;
    Ok(dir)
}

/// Sends a background job's `tracing` output (info and above) to `logs\<name>.log`, a new file
/// each run, so its warnings aren't lost (they were, with no subscriber in the child process).
// shortcut: not scrubbed (the crash rules aren't set up in a child) and never put in problem
// reports; scrub it before attaching it to one.
pub fn init_child(name: &str) -> io::Result<()> {
    let dir = backsight_config::app_dir().map_err(io::Error::other)?.join("logs");
    fs::create_dir_all(&dir)?;
    let file = fs::File::create(dir.join(format!("{name}.log")))?;
    tracing_subscriber::fmt()
        .with_writer(Mutex::new(file))
        .with_max_level(tracing::Level::INFO)
        .try_init()
        .map_err(io::Error::other)
}

/// Sends this background job's `tracing` output (info and above) to its own
/// `logs\<name> <local time>.log`, keeping the newest 20 of that kind.
// shortcut: not scrubbed, like `init_child`; scrub it before attaching it to a problem report.
pub fn init_job(name: &str) -> io::Result<()> {
    let dir = backsight_config::app_dir().map_err(io::Error::other)?.join("logs");
    fs::create_dir_all(&dir)?;
    keep_newest(&dir, &format!("{name} "), JOB_LOGS - 1);
    let file = fs::File::create(dir.join(format!("{name} {}.log", crate::system::local_time_stamp())))?;
    tracing_subscriber::fmt()
        .with_writer(Mutex::new(file))
        .with_max_level(tracing::Level::INFO)
        .try_init()
        .map_err(io::Error::other)
}

/// The earlier runs' logs moved one along, the oldest beyond [`OLD_LOGS`] dropped, and
/// `backsight.log` (none on the first run) becoming `backsight.old.log`.
fn rotate(dir: &Path) {
    let old =
        |n: usize| dir.join(if n == 1 { "backsight.old.log".to_owned() } else { format!("backsight.old.{n}.log") });
    let _ = fs::remove_file(old(OLD_LOGS));
    for n in (1..OLD_LOGS).rev() {
        let _ = fs::rename(old(n), old(n + 1));
    }
    let _ = fs::rename(dir.join("backsight.log"), old(1));
}

/// Removes all but the newest `keep` `.log` files in `dir` whose names start with `prefix` (their
/// names sort by time).
fn keep_newest(dir: &Path, prefix: &str, keep: usize) {
    let mut logs: Vec<PathBuf> = fs::read_dir(dir)
        .into_iter()
        .flatten()
        .flatten()
        .map(|e| e.path())
        .filter(|p| {
            p.file_name().and_then(|n| n.to_str()).is_some_and(|n| n.starts_with(prefix) && n.ends_with(".log"))
        })
        .collect();
    logs.sort();
    for p in &logs[..logs.len().saturating_sub(keep)] {
        let _ = fs::remove_file(p);
    }
}

/// Scrubs each write; `tracing` writes one whole event at a time.
struct Scrubbed<W>(W);

impl<W: Write> Write for Scrubbed<W> {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        self.0.write_all(crate::crash::scrub_installed(&String::from_utf8_lossy(buf)).as_bytes())?;
        Ok(buf.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        self.0.flush()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn five_earlier_runs_are_kept() {
        let dir = tempfile::tempdir().unwrap();
        for run in 1..=8 {
            rotate(dir.path());
            fs::write(dir.path().join("backsight.log"), format!("run {run}")).unwrap();
        }
        let read = |name: &str| fs::read_to_string(dir.path().join(name)).ok();
        assert_eq!(read("backsight.log").as_deref(), Some("run 8"));
        assert_eq!(read("backsight.old.log").as_deref(), Some("run 7"));
        assert_eq!(read("backsight.old.5.log").as_deref(), Some("run 3"));
        assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 1 + OLD_LOGS, "no older ones");
    }

    #[test]
    fn only_the_newest_job_logs_of_a_kind_are_kept() {
        let dir = tempfile::tempdir().unwrap();
        for i in 0..25 {
            fs::write(dir.path().join(format!("highlights 2026-11-23 20.{i:02}.00.log")), "").unwrap();
        }
        fs::write(dir.path().join("shorts.log"), "").unwrap();
        keep_newest(dir.path(), "highlights ", JOB_LOGS - 1);
        let mut left: Vec<_> = fs::read_dir(dir.path()).unwrap().map(|e| e.unwrap().file_name()).collect();
        left.sort();
        assert_eq!(left.len(), JOB_LOGS, "19 jobs and the shorts log");
        assert_eq!(left[0], "highlights 2026-11-23 20.06.00.log");
    }
}
