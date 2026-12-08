//! A game's still-overlay map, merged across its shorts: per sample of the framing grid, how many
//! shorts found it still. Kept as a small greyscale image beside the bank (binary PGM, the number
//! of shorts merged in a `# shorts N` line), one per game.

use std::{fs, io, path::Path};

/// The merged map of one game.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Map {
    pub cols: u32,
    pub rows: u32,
    /// Shorts merged in.
    pub shorts: u32,
    /// Per sample, row by row: how many of them found it part of the still overlay.
    pub counts: Vec<u8>,
}

impl Map {
    /// `still` (one short's overlay, `cols`×`rows`) added to `old`. A map of another grid size (a
    /// game recorded at another shape) starts again: it is measured, not the user's, and comes back.
    pub fn merge(old: Option<Map>, cols: u32, rows: u32, still: &[bool]) -> Option<Map> {
        if still.len() != (cols as usize) * (rows as usize) || still.is_empty() {
            return old;
        }
        let mut m = old.filter(|m| (m.cols, m.rows) == (cols, rows)).unwrap_or(Map {
            cols,
            rows,
            shorts: 0,
            counts: vec![0; still.len()],
        });
        // At the top, both halve: the share each sample has stays.
        if m.shorts == u32::from(u8::MAX) {
            m.shorts /= 2;
            m.counts.iter_mut().for_each(|c| *c /= 2);
        }
        m.shorts += 1;
        for (c, &s) in m.counts.iter_mut().zip(still) {
            *c = c.saturating_add(u8::from(s));
        }
        Some(m)
    }

    /// The samples most of the shorts found still.
    pub fn mask(&self) -> Vec<bool> {
        self.counts.iter().map(|&c| u32::from(c) * 2 > self.shorts).collect()
    }

    pub fn to_bytes(&self) -> Vec<u8> {
        let mut out = format!("P5\n# shorts {}\n{} {}\n255\n", self.shorts, self.cols, self.rows).into_bytes();
        out.extend_from_slice(&self.counts);
        out
    }

    /// Reads a map written by [`Map::to_bytes`]; `None` for anything else.
    pub fn from_bytes(bytes: &[u8]) -> Option<Map> {
        let mut lines = bytes.splitn(5, |&b| b == b'\n');
        let mut next = || std::str::from_utf8(lines.next()?).ok();
        if next()? != "P5" {
            return None;
        }
        let shorts: u32 = next()?.strip_prefix("# shorts ")?.parse().ok()?;
        let (cols, rows) = next()?.split_once(' ')?;
        let (cols, rows): (u32, u32) = (cols.parse().ok()?, rows.parse().ok()?);
        if next()? != "255" || shorts == 0 || shorts > 255 {
            return None;
        }
        let counts = lines.next()?.to_vec();
        (cols.checked_mul(rows)? as usize == counts.len() && !counts.is_empty()).then_some(Map {
            cols,
            rows,
            shorts,
            counts,
        })
    }

    pub fn read(path: &Path) -> Option<Map> {
        Map::from_bytes(&fs::read(path).ok()?)
    }

    /// Written through a `.part` file and a rename, so a power cut never leaves half a map.
    pub fn write(&self, path: &Path) -> io::Result<()> {
        if let Some(dir) = path.parent() {
            fs::create_dir_all(dir)?;
        }
        let part = path.with_extension("part");
        fs::write(&part, self.to_bytes())?;
        fs::rename(&part, path)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn maps_merge_across_shorts_and_read_back() {
        let one = Map::merge(None, 2, 2, &[true, true, false, false]).unwrap();
        let two = Map::merge(Some(one), 2, 2, &[true, false, false, true]).unwrap();
        assert_eq!((two.shorts, two.counts.clone()), (2, vec![2, 1, 0, 1]));
        assert_eq!(two.mask(), [true, false, false, false], "still in most shorts");
        let three = Map::merge(Some(two.clone()), 2, 2, &[true, true, false, false]).unwrap();
        assert_eq!(three.mask(), [true, true, false, false]);
        assert_eq!(Map::from_bytes(&three.to_bytes()), Some(three.clone()));
        assert_eq!(Map::merge(Some(three.clone()), 2, 2, &[true]), Some(three.clone()), "not this grid: kept");
        let other = Map::merge(Some(three), 1, 2, &[true, false]).unwrap();
        assert_eq!((other.shorts, other.cols), (1, 1), "another grid starts again");
        for bad in [
            &b""[..],
            b"P5\n# shorts 1\n2 2\n255\n\x01",
            b"P6\n# shorts 1\n1 1\n255\n\x01",
            b"P5\n# shorts 0\n1 1\n255\n\x01",
            b"P5\n# shorts 256\n1 1\n255\n\x01",
        ] {
            assert_eq!(Map::from_bytes(bad), None, "{bad:?}");
        }
        assert_eq!(Map::from_bytes(b"P5\n# shorts 255\n1 1\n255\n\x01").map(|m| m.shorts), Some(255), "the most");
    }

    #[test]
    fn a_full_count_halves_and_keeps_its_share() {
        let mut m = Map::merge(None, 1, 2, &[true, false]);
        for _ in 0..300 {
            m = Map::merge(m, 1, 2, &[true, false]);
        }
        let m = m.unwrap();
        assert!(m.shorts <= 255 && m.counts[0] as u32 == m.shorts && m.counts[1] == 0, "{m:?}");
        assert_eq!(m.mask(), [true, false]);
    }

    #[test]
    fn a_map_is_written_whole() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("hud").join("a.pgm");
        let m = Map::merge(None, 2, 1, &[true, false]).unwrap();
        m.write(&path).unwrap();
        assert_eq!(Map::read(&path), Some(m));
        assert!(!path.with_extension("part").exists());
    }
}
