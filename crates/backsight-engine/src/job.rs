//! A Windows job object that kills Backsight's helper processes (encoder tests, captions, highlights, shorts, titles) when Backsight exits, however it
//! exits. Platform edge: the only place that calls the job-object API.

use std::{ffi::c_void, os::windows::io::AsRawHandle, process::Child, sync::OnceLock};
use windows::{
    Win32::{
        Foundation::{CloseHandle, HANDLE},
        System::JobObjects::{
            AssignProcessToJobObject, CreateJobObjectW, JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
            JOBOBJECT_EXTENDED_LIMIT_INFORMATION, JobObjectExtendedLimitInformation, SetInformationJobObject,
            TerminateJobObject,
        },
    },
    core::PCWSTR,
};

struct Job(HANDLE);

// SAFETY: a job handle is a reference to a kernel object; any thread may use it.
unsafe impl Send for Job {}
// SAFETY: as above; nothing here mutates the handle.
unsafe impl Sync for Job {}

/// The one job, made on first use and never closed: the OS closes it when Backsight exits, which
/// (with `KILL_ON_JOB_CLOSE`) ends every process in it. `None` if it couldn't be made.
static JOB: OnceLock<Option<Job>> = OnceLock::new();

fn create() -> Option<Job> {
    // SAFETY: a new unnamed job with default security; the handle is ours and is kept for the
    // life of the process. `info` is a plain struct that lives through the call, and the size
    // passed is its own.
    unsafe {
        let job = CreateJobObjectW(None, PCWSTR::null()).ok()?;
        let mut info = JOBOBJECT_EXTENDED_LIMIT_INFORMATION::default();
        info.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
        SetInformationJobObject(
            job,
            JobObjectExtendedLimitInformation,
            (&raw const info).cast::<c_void>(),
            size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32,
        )
        .ok()?;
        Some(Job(job))
    }
}

/// Puts `child` in the job, so it dies with Backsight. Returns whether that worked; a child that
/// isn't in the job only costs a stray process when Backsight is killed while it runs.
pub fn kill_on_exit(child: &Child) -> bool {
    let Some(job) = JOB.get_or_init(create) else {
        tracing::warn!("couldn't make the job that ends helper processes with Backsight");
        return false;
    };
    // SAFETY: both handles are valid: the job lives for the whole process and `child` owns its
    // process handle for the duration of the call.
    let result = unsafe { AssignProcessToJobObject(job.0, HANDLE(child.as_raw_handle())) };
    if let Err(e) = &result {
        tracing::warn!("couldn't put a helper process in the job: {e}");
    }
    result.is_ok()
}

/// A job of its own for one helper and every process it starts (yt-dlp's one-file exe runs its
/// work in a second process, which killing the first leaves running). Ended with [`Tree::kill`],
/// when dropped, and when Backsight exits.
pub struct Tree(Job);

impl Tree {
    /// Puts `child` in a new job; `None` (logged) if that failed.
    pub fn new(child: &Child) -> Option<Self> {
        let job = Tree(create()?);
        // SAFETY: both handles are valid: the job is ours and `child` owns its process handle
        // for the duration of the call.
        unsafe { AssignProcessToJobObject(job.0.0, HANDLE(child.as_raw_handle())) }
            .map_err(|e| tracing::warn!("couldn't put a helper process in its own job: {e}"))
            .ok()?;
        Some(job)
    }

    /// Ends every process in the job.
    pub fn kill(&self) {
        // SAFETY: the handle is ours and open until drop.
        if let Err(e) = unsafe { TerminateJobObject(self.0.0, 1) } {
            tracing::warn!("couldn't end a helper's processes: {e}");
        }
    }
}

impl Drop for Tree {
    fn drop(&mut self) {
        // SAFETY: the handle is ours and closed once; with KILL_ON_JOB_CLOSE this ends what is left.
        let _ = unsafe { CloseHandle(self.0.0) };
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::process::Command;

    #[test]
    fn a_child_joins_the_job() {
        let mut child = Command::new("ping").args(["-n", "30", "127.0.0.1"]).spawn().unwrap();
        let joined = kill_on_exit(&child);
        let _ = child.kill();
        let _ = child.wait();
        assert!(joined);
    }

    #[test]
    fn a_tree_ends_the_processes_its_helper_started() {
        use std::io::Read;
        // cmd starts ping, which holds the output pipe: it closes only once ping has ended too.
        let mut child = Command::new("cmd")
            .args(["/c", "ping -n 30 127.0.0.1"])
            .stdout(std::process::Stdio::piped())
            .spawn()
            .unwrap();
        let tree = Tree::new(&child).unwrap();
        std::thread::sleep(std::time::Duration::from_millis(500));
        let t0 = std::time::Instant::now();
        tree.kill();
        let _ = child.stdout.take().unwrap().read_to_end(&mut Vec::new());
        child.wait().unwrap();
        assert!(t0.elapsed() < std::time::Duration::from_secs(5), "ping outlived the job");
    }
}
