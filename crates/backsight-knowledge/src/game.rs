//! Which game a video is of, the name its facts (and its webcam box and kind of video) are kept by.

use std::path::Path;

/// Whether `path` is somewhere inside `folder` (case doesn't matter on Windows).
pub fn inside(path: &Path, folder: &Path) -> bool {
    let low = |p: &Path| p.to_string_lossy().replace('/', "\\").to_lowercase();
    let folder = low(folder);
    low(path).starts_with(&format!("{}\\", folder.trim_end_matches('\\')))
}

/// Where Backsight's time stamp (` 2026-11-21 20.15.03`, maybe followed by ` (2)`) starts in a
/// file name without its extension, if it ends with one and has a name before it.
pub fn stamp_at(stem: &str) -> Option<usize> {
    // A taken name gets " (2)", " (3)" …
    let base = match stem.strip_suffix(')').and_then(|s| s.rsplit_once(" (")) {
        Some((base, n)) if !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()) => base,
        _ => stem,
    };
    const PATTERN: &[u8] = b" 0000-00-00 00.00.00";
    let at = base.len().checked_sub(PATTERN.len()).filter(|&at| at > 0)?;
    let fits =
        base.as_bytes()[at..].iter().zip(PATTERN).all(|(&c, &p)| if p == b'0' { c.is_ascii_digit() } else { c == p });
    fits.then_some(at)
}

/// The game a video is of: the folder it is in inside the clips folder ("A folder per game"),
/// else its name before Backsight's time stamp (`Valorant 2026-11-21 20.15.03`), else its whole
/// name. Case doesn't matter.
pub fn game_of(source: &Path, clips_folder: &Path) -> String {
    let low = |p: &Path| p.to_string_lossy().replace('/', "\\").trim_end_matches('\\').to_lowercase();
    if let Some(parent) = source.parent()
        && inside(source, clips_folder)
        && low(parent) != low(clips_folder)
        && let Some(name) = parent.file_name().map(|n| n.to_string_lossy())
        && !name.eq_ignore_ascii_case("Shorts")
    {
        return name.into_owned();
    }
    let stem = source.file_stem().unwrap_or_default().to_string_lossy();
    match stamp_at(&stem) {
        Some(at) => stem[..at].to_owned(),
        None => stem.into_owned(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_videos_game_is_its_folder_or_its_name_before_the_time_stamp() {
        let clips = Path::new(r"C:\Users\A\Videos\Backsight");
        let g = |p: &str| game_of(Path::new(p), clips);
        assert_eq!(g(r"C:\Users\A\Videos\Backsight\Valorant\Backsight 2026-11-21 20.15.03.mp4"), "Valorant");
        assert_eq!(g(r"C:\Users\A\Videos\Backsight\Valorant 2026-11-21 20.15.03.mkv"), "Valorant");
        assert_eq!(g(r"C:\Users\A\Videos\Backsight\Valorant 2026-11-21 20.15.03 (2).mp4"), "Valorant");
        assert_eq!(g(r"C:\Users\A\Videos\Backsight\Shorts\Big play (short).mp4"), "Big play (short)");
        assert_eq!(g(r"D:\Phone\holiday.mp4"), "holiday", "anything else: its own name");
        assert_eq!(g(r"D:\Elsewhere\World of Warcraft 2026-01-02 03.04.05.mp4"), "World of Warcraft");
        assert!(inside(Path::new(r"c:\users\a\videos\backsight\x.mp4"), clips));
        assert!(!inside(Path::new(r"C:\Users\A\Videos\Backsight 2\x.mp4"), clips));
    }
}
