//! The Learning videos folder as an inbox: a video put there (copied, saved from a browser,
//! downloaded from YouTube Studio) is listed on the Learn page by itself, once. Only the folder's
//! own files, not its subfolders, and only once a file stopped growing and nothing is writing it,
//! so a half-copied file is never read. Each one is offered once: a video the user forgot there
//! doesn't come back.

use crate::library::{MediaKind, kind_of};
use std::{
    collections::{HashMap, HashSet},
    fs,
    os::windows::fs::OpenOptionsExt,
    path::{Path, PathBuf},
};

/// What the watch remembers: the sizes seen at the last look, and the files already offered.
pub struct Watch {
    before: HashMap<PathBuf, (u64, u64)>,
    offered: HashSet<String>,
    /// Where [`Watch::offered`] is kept between runs (`None`: only in memory).
    file: Option<PathBuf>,
    /// No list kept yet (first start of a version with the watch): what is already in the folder
    /// was put there before (by the old downloader, which listed it itself) and isn't offered.
    first: bool,
}

/// How a file is told apart in [`Watch::offered`]: its name and size (another video saved under
/// the same name is a new one).
fn key(name: &str, bytes: u64) -> String {
    format!("{name}|{bytes}")
}

/// Video types the Learn page's **Add video files** also takes, beyond the encoders' own.
const MORE_VIDEO: [&str; 2] = ["m4v", "avi"];

/// Whether another program still has `path` open for writing (a copy that set the final size
/// first doesn't change the folder's listing until it closes the file).
fn being_written(path: &Path) -> bool {
    // FILE_SHARE_READ only: refused while any other handle may write.
    fs::OpenOptions::new().read(true).share_mode(1).open(path).is_err()
}

impl Watch {
    /// A watch that keeps what it offered in `file` (one line per video).
    pub fn new(file: Option<PathBuf>) -> Self {
        let text = file.as_deref().map(fs::read_to_string);
        let first = matches!(&text, Some(Err(e)) if e.kind() == std::io::ErrorKind::NotFound);
        let offered = text.and_then(Result::ok).map(|t| t.lines().map(str::to_owned).collect()).unwrap_or_default();
        Watch { before: HashMap::new(), offered, file, first }
    }

    /// Looks at `folder` and hands `add` each new video whose size and modified time are the same
    /// as at the last look; one `add` accepts (`true`) isn't handed again. Returns whether `add`
    /// accepted any. Call it every half minute or so.
    pub fn look(&mut self, folder: &Path, mut add: impl FnMut(&Path) -> bool) -> bool {
        let mut now = HashMap::new();
        for e in fs::read_dir(folder).into_iter().flatten().flatten() {
            let path = e.path();
            let ext = path.extension().and_then(|x| x.to_str()).unwrap_or_default().to_ascii_lowercase();
            // Links are skipped: `file_type` doesn't follow them.
            let file = e.file_type().is_ok_and(|t| t.is_file());
            let video = kind_of(&ext) == Some(MediaKind::Video) || MORE_VIDEO.contains(&ext.as_str());
            if !file || !video || path.to_str().is_none() {
                continue;
            }
            let Ok(meta) = e.metadata() else { continue };
            let modified = meta.modified().ok().and_then(|m| m.duration_since(std::time::UNIX_EPOCH).ok());
            now.insert(path, (meta.len(), modified.map_or(0, |d| d.as_millis() as u64)));
        }
        let name = |p: &Path| p.file_name().unwrap_or_default().to_string_lossy().into_owned();
        let mut changed = false;
        if self.first {
            self.offered.extend(now.iter().map(|(p, s)| key(&name(p), s.0)));
            self.first = false;
            changed = true;
        }
        let mut accepted = false;
        for (p, s) in &now {
            let k = key(&name(p), s.0);
            if s.0 == 0 || self.before.get(p) != Some(s) || self.offered.contains(&k) || being_written(p) {
                continue;
            }
            if add(p) {
                self.offered.insert(k);
                accepted = true;
                changed = true;
            }
        }
        if changed && let Some(file) = &self.file {
            let mut lines: Vec<&str> = self.offered.iter().map(String::as_str).collect();
            lines.sort_unstable();
            let text = lines.iter().map(|l| format!("{l}\n")).collect::<String>();
            if let Err(e) = crate::highlights::write_atomic(file, text.as_bytes()) {
                tracing::warn!("learn folder: can't keep what was offered: {e}");
            }
        }
        self.before = now;
        accepted
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// One look, returning the videos handed over (all accepted).
    fn look(w: &mut Watch, folder: &Path) -> Vec<PathBuf> {
        let mut got = Vec::new();
        w.look(folder, |p| {
            got.push(p.to_path_buf());
            true
        });
        got
    }

    #[test]
    fn a_video_is_offered_once_after_it_stops_growing() {
        let dir = tempfile::tempdir().unwrap();
        let kept = dir.path().join("offered.txt");
        fs::write(&kept, "").unwrap();
        let folder = dir.path().join("in");
        fs::create_dir(&folder).unwrap();
        let video = folder.join("Match.mp4");
        fs::write(&video, b"half").unwrap();
        fs::write(folder.join("notes.txt"), b"not a video").unwrap();
        fs::create_dir(folder.join("sub")).unwrap();
        fs::write(folder.join("sub").join("deep.mp4"), b"inside a subfolder").unwrap();
        fs::write(folder.join("empty.mp4"), b"").unwrap();
        let mut w = Watch::new(Some(kept.clone()));
        assert!(look(&mut w, &folder).is_empty(), "first look: not known to be finished yet");
        fs::write(&video, b"half and the rest").unwrap();
        assert!(look(&mut w, &folder).is_empty(), "still growing");
        {
            // Open for writing (a copy that set the final size first): not yet.
            let _writing = fs::OpenOptions::new().write(true).open(&video).unwrap();
            assert!(look(&mut w, &folder).is_empty(), "still being written");
        }
        assert_eq!(look(&mut w, &folder), std::slice::from_ref(&video), "finished");
        assert!(look(&mut w, &folder).is_empty(), "offered once");
        // After a restart too, until another video is saved under its name.
        let mut w = Watch::new(Some(kept));
        look(&mut w, &folder);
        assert!(look(&mut w, &folder).is_empty(), "remembered");
        fs::write(&video, b"a different video now").unwrap();
        look(&mut w, &folder);
        assert_eq!(look(&mut w, &folder), [video]);
    }

    #[test]
    fn a_refused_video_is_handed_again_and_old_ones_are_not_offered() {
        let dir = tempfile::tempdir().unwrap();
        let kept = dir.path().join("offered.txt");
        fs::write(dir.path().join("old.avi"), b"from before the watch").unwrap();
        let mut w = Watch::new(Some(kept.clone()));
        w.look(dir.path(), |_| true);
        assert!(look(&mut w, dir.path()).is_empty(), "already there on the first start");
        assert!(kept.exists(), "the first start is kept even with nothing new");
        let new = dir.path().join("new.m4v");
        fs::write(&new, b"added later").unwrap();
        look(&mut w, dir.path());
        assert!(!w.look(dir.path(), |_| false), "refused");
        assert_eq!(look(&mut w, dir.path()), [new], "handed again");
    }
}
