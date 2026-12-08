//! The Learn page's videos (ADR 0024): added by the user, each with the game and owner they chose
//! and how far learning it got. Videos the bank only saw (a highlights search, a short) aren't
//! listed there.

use crate::Bank;
use rusqlite::{OptionalExtension, params};
use serde::Serialize;
use std::path::Path;

/// Where a listed video stands.
pub mod state {
    /// Added, nothing learned yet.
    pub const READY: &str = "ready";
    /// A link waiting for its download.
    pub const WAITING: &str = "waiting";
    pub const DOWNLOADING: &str = "downloading";
    /// A download or learning that failed, or a download stopped (`error` says why): Try again.
    pub const FAILED: &str = "failed";
    /// Being learned from now.
    pub const LEARNING: &str = "learning";
    /// Every stage done.
    pub const LEARNED: &str = "learned";
    /// Learning stopped by the user part way: Resume or Start over.
    pub const STOPPED: &str = "stopped";
    /// Learned, then the video file was deleted: what was learned stays.
    pub const KEPT: &str = "kept";
}

/// The stages of learning from a video, as bits of `stages_done`; each one done is kept, so Resume
/// goes on with the next.
pub mod stage {
    /// What is said: names and the game's own voice lines.
    pub const WORDS: u32 = 1;
    /// The style of a short video (nothing measured in a long one): [`super::style`].
    pub const STYLE: u32 = 2;
    /// Every stage there is now.
    pub const ALL: u32 = WORDS | STYLE;
}

/// The style measures of a short video, each kept as a fact of kind [`crate::kinds::STYLE`].
pub mod style {
    /// When its loudest stretch begins (ms): how long its lead-in is.
    pub const LEAD: &str = "lead";
    /// The average time between shot changes (ms).
    pub const SHOT: &str = "shot";
    /// Words said a minute.
    pub const WPM: &str = "wpm";
    /// How long it is (ms).
    pub const LENGTH: &str = "length";
    /// The longest lead-in (ms): action first loud later than this isn't a lead-in (a short loud
    /// throughout, measured on real ones, gets loud only at its end).
    pub const LEAD_MOST_MS: u64 = 10_000;
    /// Only videos up to this long (ms) are measured: full matches have no editing to learn from.
    pub const MOST_MS: u64 = 180_000;
    /// A measure is used once this many videos of a game have it.
    pub const VIDEOS: usize = 3;

    /// The fact key of `measure` of video `id`.
    pub fn key(measure: &str, id: i64) -> String {
        format!("{measure}:v{id}")
    }

    /// The measure to use from [`crate::Bank::style_values`]: the median of the user's own videos
    /// when [`VIDEOS`] of them have it, else of all of them; `None` with fewer. Also the facts used.
    pub fn pick(values: &[(i64, f64, bool)]) -> Option<(f64, Vec<i64>)> {
        let own: Vec<&(i64, f64, bool)> = values.iter().filter(|v| v.2).collect();
        let mut chosen: Vec<&(i64, f64, bool)> = if own.len() >= VIDEOS { own } else { values.iter().collect() };
        if chosen.len() < VIDEOS {
            return None;
        }
        chosen.sort_by(|a, b| a.1.total_cmp(&b.1));
        let n = chosen.len();
        let median = if n % 2 == 1 { chosen[n / 2].1 } else { (chosen[n / 2 - 1].1 + chosen[n / 2].1) / 2.0 };
        Some((median, chosen.iter().map(|v| v.0).collect()))
    }
}

/// A video on the Learn page.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Listed {
    pub id: i64,
    pub name: String,
    pub title: String,
    pub path: String,
    pub source_url: String,
    pub game: String,
    pub own: bool,
    pub bytes: u64,
    pub state: String,
    pub stages_done: u32,
    pub error: String,
    pub added_ms: u64,
}

/// One thing learned from a video: the fact, how many videos it was heard in, and whether the user
/// said it was wrong.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Learned {
    pub id: i64,
    pub kind: String,
    pub key: String,
    /// Its value (`{"v": number}` for a style measure, `{}` for most).
    pub value: String,
    pub videos: u32,
    pub wrong: bool,
}

/// A video being added to the Learn page.
#[derive(Debug, Clone)]
pub struct Added<'a> {
    /// [`crate::ident`].
    pub ident: &'a str,
    pub path: &'a str,
    /// Its file name, never the folder.
    pub name: &'a str,
    /// Its title where it came from (empty for a file).
    pub title: &'a str,
    pub source_url: &'a str,
    pub game: &'a str,
    pub own: bool,
    pub bytes: u64,
}

impl Bank {
    /// Lists `a` on the Learn page (again: its row is kept, with the game and owner chosen
    /// before). Returns its id.
    pub fn learn_add(&self, a: &Added, now_ms: u64) -> rusqlite::Result<i64> {
        self.in_one(|b| {
            let before: Option<(i64, bool)> = b
                .db
                .query_row("SELECT id, chosen FROM videos WHERE ident = ?1", [a.ident], |r| Ok((r.get(0)?, r.get(1)?)))
                .optional()?;
            let id: i64 = b.db.query_row(
                "INSERT INTO videos (ident, name, game, own, added_ms, path, title, source_url, bytes)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)
                 ON CONFLICT(ident) DO UPDATE SET name = ?2, path = ?6, bytes = ?9,
                     added_ms = CASE WHEN state = '' THEN ?5 ELSE added_ms END,
                     title = CASE WHEN ?7 = '' THEN title ELSE ?7 END,
                     source_url = CASE WHEN ?8 = '' THEN source_url ELSE ?8 END
                 RETURNING id",
                params![a.ident, a.name, a.game, a.own, now_ms as i64, a.path, a.title, a.source_url, a.bytes as i64],
                |r| r.get(0),
            )?;
            b.db.execute("UPDATE videos SET state = ?2 WHERE id = ?1 AND state = ''", params![id, state::READY])?;
            // A deleted video's file is back (restored from the Recycle Bin): learned, with its file.
            b.db.execute(
                "UPDATE videos SET state = ?2 WHERE id = ?1 AND state = ?3",
                params![id, state::LEARNED, state::KEPT],
            )?;
            match before {
                // No guess: nothing is chosen until the user types the game.
                _ if a.game.is_empty() => {}
                // Seen before without a choice (a highlights search guessed its game): the user's
                // answer now, and what was learned under the guess goes.
                Some((_, false)) => {
                    b.choose(id, a.game, a.own)?;
                }
                Some((_, true)) => {}
                None => {
                    b.db.execute("UPDATE videos SET chosen = 1 WHERE id = ?1", [id])?;
                }
            }
            Ok(id)
        })
    }

    /// Whether the video at `url` is already listed as a file (downloaded before), so it isn't
    /// downloaded and counted a second time.
    pub fn learn_has_link(&self, url: &str) -> bool {
        self.db
            .query_row(
                "SELECT 1 FROM videos WHERE source_url = ?1 AND ident != ?2 AND state != ''",
                params![url, format!("link:{url}")],
                |_| Ok(()),
            )
            .optional()
            .is_ok_and(|r| r.is_some())
    }

    /// Video `id`'s [`crate::ident`], if it is listed.
    pub fn learn_ident(&self, id: i64) -> Option<String> {
        self.db.query_row("SELECT ident FROM videos WHERE id = ?1", [id], |r| r.get(0)).optional().ok().flatten()
    }

    /// Lists the link `url` on the Learn page to be downloaded (again, when it failed before).
    /// Returns its id. Someone else's until the user says otherwise.
    pub fn learn_add_link(&self, url: &str, now_ms: u64) -> rusqlite::Result<i64> {
        self.in_one(|b| {
            let id = b.db.query_row(
                "INSERT INTO videos (ident, name, game, own, added_ms, title, source_url, state)
                 VALUES (?1, ?2, '', 0, ?3, ?2, ?2, ?4)
                 ON CONFLICT(ident) DO UPDATE SET added_ms = ?3
                 RETURNING id",
                params![format!("link:{url}"), url, now_ms as i64, state::WAITING],
                |r| r.get(0),
            )?;
            b.db.execute(
                "UPDATE videos SET state = ?2, error = '' WHERE id = ?1 AND state IN ('', ?3)",
                params![id, state::WAITING, state::FAILED],
            )?;
            Ok(id)
        })
    }

    /// The links to download, oldest first (one cut off by a crash or quit too): id and link.
    pub fn learn_to_download(&self) -> rusqlite::Result<Vec<(i64, String)>> {
        let mut q =
            self.db.prepare("SELECT id, source_url FROM videos WHERE state IN (?1, ?2) ORDER BY added_ms, id")?;
        q.query_map(params![state::WAITING, state::DOWNLOADING], |r| Ok((r.get(0)?, r.get(1)?)))?.collect()
    }

    /// Link `id`'s download state, and why it failed. Only while it is a link: a downloaded video
    /// keeps its state (a Stop or Try again pressed as its download ended).
    pub fn learn_state(&self, id: i64, state: &str, error: &str) -> rusqlite::Result<()> {
        self.db.execute(
            "UPDATE videos SET state = ?2, error = ?3 WHERE id = ?1 AND path = ''",
            params![id, state, error],
        )?;
        Ok(())
    }

    /// Video file `id`'s learning state, and why it failed (never a link still to download).
    pub fn learn_stage_state(&self, id: i64, state: &str, error: &str) -> rusqlite::Result<()> {
        self.db.execute(
            // A deleted video's file is gone: nothing to learn from again.
            "UPDATE videos SET state = ?2, error = ?3 WHERE id = ?1 AND path != '' AND state != ?4",
            params![id, state, error, state::KEPT],
        )?;
        Ok(())
    }

    /// The videos to learn from, oldest first (one cut off by a crash or quit too): id, file and
    /// the stages done, and whether it was learned before (it only lacks a stage added since).
    /// Only with a game chosen: what is learned goes with that game.
    pub fn learn_to_learn(&self) -> rusqlite::Result<Vec<(i64, String, u32, bool)>> {
        let mut q = self.db.prepare(
            "SELECT id, path, stages_done, state = ?3 FROM videos
             WHERE (state IN (?1, ?2) OR (state = ?3 AND stages_done & ?4 != ?4))
                 AND path != '' AND chosen = 1 AND trim(game) != '' ORDER BY added_ms, id",
        )?;
        q.query_map(params![state::READY, state::LEARNING, state::LEARNED, stage::ALL], |r| {
            Ok((r.get(0)?, r.get(1)?, r.get::<_, i64>(2)?.max(0) as u32, r.get(3)?))
        })?
        .collect()
    }

    /// Stage `done` of video `id` is learned; with every stage done it is learned.
    pub fn learn_stage_done(&self, id: i64, done: u32) -> rusqlite::Result<()> {
        self.db.execute(
            "UPDATE videos SET stages_done = stages_done | ?2,
                state = CASE WHEN (stages_done | ?2) & ?3 = ?3 THEN ?4 ELSE state END, error = ''
             WHERE id = ?1 AND path != '' AND state != ?5",
            params![id, done, stage::ALL, state::LEARNED, state::KEPT],
        )?;
        Ok(())
    }

    /// Start over: what was learned from video `id` goes and it is learned again from the start.
    /// Not in a transaction of its own: the caller's ([`Bank::in_one`]).
    pub fn learn_start_over(&self, id: i64) -> rusqlite::Result<()> {
        // A deleted video can't be learned again: what was learned from it stays.
        if self.is_kept(id) {
            return Ok(());
        }
        self.db.execute("DELETE FROM evidence WHERE video_id = ?1", [id])?;
        self.drop_orphans()?;
        self.db.execute(
            "UPDATE videos SET stages_done = 0, state = ?2, error = '' WHERE id = ?1 AND path != ''",
            params![id, state::READY],
        )?;
        Ok(())
    }

    /// A link's title, and its game guessed from it, unless the user chose one.
    pub fn learn_titled(&self, id: i64, title: &str, game: &str) -> rusqlite::Result<()> {
        self.db.execute(
            "UPDATE videos SET title = ?2, game = CASE WHEN chosen = 1 OR ?3 = '' THEN game ELSE ?3 END WHERE id = ?1",
            params![id, title, game],
        )?;
        if !game.is_empty() {
            self.db.execute("UPDATE videos SET chosen = 1 WHERE id = ?1", [id])?;
        }
        Ok(())
    }

    /// Link `id` was downloaded to `a.path`: the row becomes that file's (`a.ident`), ready to
    /// learn. When the bank already knew that file (added before), that row takes the link and
    /// this one goes. Returns the row's id.
    pub fn learn_downloaded(&self, id: i64, a: &Added, now_ms: u64) -> rusqlite::Result<i64> {
        self.in_one(|b| {
            let other: Option<i64> = b
                .db
                .query_row("SELECT id FROM videos WHERE ident = ?1 AND id != ?2", params![a.ident, id], |r| r.get(0))
                .optional()?;
            if let Some(other) = other {
                b.db.execute(
                    "UPDATE videos SET source_url = (SELECT source_url FROM videos WHERE id = ?2),
                         title = (SELECT title FROM videos WHERE id = ?2), path = ?3, name = ?4, bytes = ?5,
                         state = CASE WHEN state = '' THEN ?6 ELSE state END, added_ms = ?7
                     WHERE id = ?1",
                    params![other, id, a.path, a.name, a.bytes as i64, state::READY, now_ms as i64],
                )?;
                b.db.execute("DELETE FROM videos WHERE id = ?1", [id])?;
                return Ok(other);
            }
            b.db.execute(
                "UPDATE videos SET ident = ?2, path = ?3, name = ?4, bytes = ?5, state = ?6, error = '' WHERE id = ?1",
                params![id, a.ident, a.path, a.name, a.bytes as i64, state::READY],
            )?;
            Ok(id)
        })
    }

    /// The Learn page's videos, newest first.
    pub fn learn_list(&self) -> rusqlite::Result<Vec<Listed>> {
        let mut q = self.db.prepare(
            "SELECT id, name, title, path, source_url, game, own, bytes, state, stages_done, error, added_ms
             FROM videos WHERE state != '' ORDER BY added_ms DESC, id DESC",
        )?;
        q.query_map([], |r| {
            Ok(Listed {
                id: r.get(0)?,
                name: r.get(1)?,
                title: r.get(2)?,
                path: r.get(3)?,
                source_url: r.get(4)?,
                game: r.get(5)?,
                own: r.get(6)?,
                bytes: r.get::<_, i64>(7)?.max(0) as u64,
                state: r.get(8)?,
                stages_done: r.get::<_, i64>(9)?.max(0) as u32,
                error: r.get(10)?,
                added_ms: r.get::<_, i64>(11)?.max(0) as u64,
            })
        })?
        .collect()
    }

    /// What was learned from video `id`: by kind, then heard in most videos first.
    pub fn learned_from(&self, id: i64) -> rusqlite::Result<Vec<Learned>> {
        let mut q = self.db.prepare(
            "SELECT f.id, f.kind, f.key, f.value,
                 (SELECT count(DISTINCT e2.video_id) FROM evidence e2 WHERE e2.fact_id = f.id),
                 EXISTS (SELECT 1 FROM corrections c WHERE c.subject = f.subject AND c.kind = f.kind AND c.key = f.key)
             FROM facts f WHERE EXISTS (SELECT 1 FROM evidence e WHERE e.fact_id = f.id AND e.video_id = ?1)
             ORDER BY f.kind, 5 DESC, f.key",
        )?;
        q.query_map([id], |r| {
            Ok(Learned {
                id: r.get(0)?,
                kind: r.get(1)?,
                key: r.get(2)?,
                value: r.get(3)?,
                videos: r.get::<_, i64>(4)?.max(0) as u32,
                wrong: r.get(5)?,
            })
        })?
        .collect()
    }

    /// `measure` of each short video of `subject` that has it, not said to be wrong: (fact id,
    /// value, whether the video is the user's own).
    pub fn style_values(&self, subject: &str, measure: &str) -> rusqlite::Result<Vec<(i64, f64, bool)>> {
        let mut q = self.db.prepare(
            "SELECT f.id, f.value, v.own FROM facts f JOIN evidence e ON e.fact_id = f.id JOIN videos v ON v.id = e.video_id
             WHERE f.subject = ?1 AND f.kind = ?2 AND f.key LIKE ?3 AND NOT EXISTS
                 (SELECT 1 FROM corrections c WHERE c.subject = f.subject AND c.kind = f.kind AND c.key = f.key)
             GROUP BY f.id ORDER BY f.id",
        )?;
        let rows = q.query_map(params![subject, crate::kinds::STYLE, format!("{measure}:v%")], |r| {
            Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?, r.get::<_, bool>(2)?))
        })?;
        let mut out = Vec::new();
        for row in rows {
            let (id, value, own) = row?;
            if let Some(v) = serde_json::from_str::<serde_json::Value>(&value).ok().and_then(|j| j["v"].as_f64()) {
                out.push((id, v, own));
            }
        }
        Ok(out)
    }

    /// Video `id`'s file was deleted after it was learned: its row and what was learned stay.
    /// `false` when it isn't a learned video.
    pub fn learn_kept(&self, id: i64) -> rusqlite::Result<bool> {
        let n = self.db.execute(
            "UPDATE videos SET state = ?2, bytes = 0 WHERE id = ?1 AND state = ?3 AND path != ''",
            params![id, state::KEPT, state::LEARNED],
        )?;
        Ok(n > 0)
    }

    fn is_kept(&self, id: i64) -> bool {
        self.db
            .query_row("SELECT state = ?2 FROM videos WHERE id = ?1", params![id, state::KEPT], |r| r.get(0))
            .unwrap_or(false)
    }

    /// The user chose `game` and whose video `id` is. What was learned from it under another
    /// game or owner goes (it is learned again). `false` when there is no such video, or its file
    /// was deleted (it can't be learned again).
    pub fn choose(&self, id: i64, game: &str, own: bool) -> rusqlite::Result<bool> {
        if self.is_kept(id) {
            return Ok(false);
        }
        let Some((old_game, old_own)): Option<(String, bool)> = self
            .db
            .query_row("SELECT game, own FROM videos WHERE id = ?1", [id], |r| Ok((r.get(0)?, r.get(1)?)))
            .optional()?
        else {
            return Ok(false);
        };
        self.db.execute("UPDATE videos SET game = ?2, own = ?3, chosen = 1 WHERE id = ?1", params![id, game, own])?;
        if !old_game.eq_ignore_ascii_case(game) || old_own != own {
            self.db.execute("DELETE FROM evidence WHERE video_id = ?1", [id])?;
            self.drop_orphans()?;
            // Learned again under the new game or owner.
            self.db.execute(
                "UPDATE videos SET stages_done = 0,
                    state = CASE WHEN state IN (?3, ?4, ?5) THEN ?2 ELSE state END WHERE id = ?1 AND path != ''",
                params![id, state::READY, state::LEARNED, state::STOPPED, state::FAILED],
            )?;
        }
        Ok(true)
    }

    /// The game and owner chosen for the video at `path` (case doesn't matter), if one was.
    // shortcut: found by its path, so a listed video moved in Explorer falls back to the guess from
    // its name until it is added again; look it up by `ident` if users move them.
    pub fn chosen(&self, path: &str) -> Option<(String, bool)> {
        self.db
            .query_row(
                "SELECT game, own FROM videos WHERE chosen = 1 AND game != '' AND path = ?1 COLLATE NOCASE ORDER BY id DESC LIMIT 1",
                [path],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()
            .ok()
            .flatten()
    }

    /// The games the bank has videos of, the most videos first: the choices for "Which game?".
    /// Only games the user chose or Backsight named a recording after: a guess from any other
    /// file's name is just that name.
    pub fn games(&self) -> Vec<String> {
        let rows = || -> rusqlite::Result<Vec<(String, String, bool)>> {
            let mut q = self.db.prepare("SELECT game, name, chosen FROM videos WHERE game != ''")?;
            q.query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?.collect()
        };
        let mut counts: Vec<(String, usize)> = Vec::new();
        for (game, name, chosen) in rows().unwrap_or_default() {
            let stem = Path::new(&name).file_stem().unwrap_or_default().to_string_lossy();
            // "Backsight <time>" is a recording of no known game (the engine's FALLBACK_NAME).
            if !chosen && (crate::game::stamp_at(&stem).is_none() || game == "Backsight") {
                continue;
            }
            match counts.iter_mut().find(|(g, _)| g.eq_ignore_ascii_case(&game)) {
                Some((_, n)) => *n += 1,
                None => counts.push((game, 1)),
            }
        }
        counts.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
        counts.into_iter().take(100).map(|(g, _)| g).collect()
    }

    /// The subject (a game's) whose overlay map video `id` added to, if it did.
    pub fn hud_learned_from(&self, id: i64) -> Option<String> {
        self.db
            .query_row(
                "SELECT f.subject FROM evidence e JOIN facts f ON f.id = e.fact_id WHERE e.video_id = ?1 AND f.kind = ?2 LIMIT 1",
                params![id, crate::kinds::HUD],
                |r| r.get(0),
            )
            .optional()
            .ok()
            .flatten()
    }

    /// Forgets every `kind` fact about `subject`, whatever it was learned from.
    pub fn drop_facts(&self, subject: &str, kind: &str) -> rusqlite::Result<()> {
        self.db.execute("DELETE FROM facts WHERE subject = ?1 AND kind = ?2", params![subject, kind])?;
        Ok(())
    }
}

/// The game a video's `title` names, of `known` games: the longest one written in it as whole
/// words (case doesn't matter).
pub fn guess_game(title: &str, known: &[String]) -> Option<String> {
    let title = title.to_lowercase();
    let whole = |at: usize, len: usize| {
        let before = title[..at].chars().next_back().is_none_or(|c| !c.is_alphanumeric());
        let after = title[at + len..].chars().next().is_none_or(|c| !c.is_alphanumeric());
        before && after
    };
    let mut best: Option<&String> = None;
    for game in known.iter().filter(|g| !g.trim().is_empty()) {
        let low = game.to_lowercase();
        let found = title.match_indices(&low).any(|(at, _)| whole(at, low.len()));
        if found && best.is_none_or(|b| game.chars().count() > b.chars().count()) {
            best = Some(game);
        }
    }
    best.cloned()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Fact, How, Video};

    const NOW: u64 = 1_800_000_000_000;

    fn bank() -> (tempfile::TempDir, Bank) {
        let dir = tempfile::tempdir().unwrap();
        let bank = Bank::open(&dir.path().join("knowledge.db"), u64::MAX, NOW).unwrap();
        (dir, bank)
    }

    fn added<'a>(ident: &'a str, path: &'a str, game: &'a str, own: bool) -> Added<'a> {
        Added { ident, path, name: "m.mp4", title: "", source_url: "", game, own, bytes: 5 }
    }

    #[test]
    fn a_video_added_keeps_the_game_chosen_and_a_guess_never_replaces_it() {
        let (_d, b) = bank();
        let id = b.learn_add(&added("v1", r"D:\Learn\m.mp4", "Valorant", false), NOW).unwrap();
        let list = b.learn_list().unwrap();
        assert_eq!(list.len(), 1);
        assert_eq!((list[0].game.as_str(), list[0].own, list[0].state.as_str()), ("Valorant", false, state::READY));
        assert_eq!(b.chosen(r"d:\learn\M.MP4"), Some(("Valorant".into(), false)), "case doesn't matter");
        assert_eq!(b.chosen(r"D:\Learn\other.mp4"), None);
        // A highlights search later guesses from the file name: the choice stays.
        let v = Video { ident: "v1".into(), name: "m.mp4".into(), game: "m".into(), own: true };
        assert_eq!(b.video(&v, NOW).unwrap(), id);
        assert_eq!(b.chosen(r"D:\Learn\m.mp4"), Some(("Valorant".into(), false)));
        // Added again: one row, still the first choice.
        assert_eq!(b.learn_add(&added("v1", r"D:\Learn\m.mp4", "Dota 2", true), NOW).unwrap(), id);
        assert_eq!(b.learn_list().unwrap()[0].game, "Valorant");
    }

    #[test]
    fn choosing_another_game_forgets_what_was_learned_under_the_old_one() {
        let (_d, b) = bank();
        let id = b.learn_add(&added("v1", "a.mp4", "Valorant", true), NOW).unwrap();
        let fact = Fact { subject: "game:valorant", kind: "caption-word", key: "Jett", value: "{}" };
        b.add(Some(id), fact, 0, How::Own, NOW).unwrap();
        assert!(b.choose(id, "VALORANT", true).unwrap(), "only the case changed: kept");
        assert_eq!(b.db.query_row("SELECT count(*) FROM facts", [], |r| r.get::<_, i64>(0)).unwrap(), 1);
        assert!(b.choose(id, "Valorant", false).unwrap());
        assert_eq!(
            b.db.query_row("SELECT count(*) FROM facts", [], |r| r.get::<_, i64>(0)).unwrap(),
            0,
            "whose changed"
        );
        assert!(!b.choose(999, "x", true).unwrap(), "no such video");
    }

    #[test]
    fn a_video_seen_before_takes_the_users_answer() {
        let (_d, b) = bank();
        let seen = Video { ident: "v1".into(), name: "x.mp4".into(), game: "x".into(), own: true };
        let id = b.video(&seen, NOW).unwrap();
        b.add(Some(id), Fact { subject: "game:x", kind: "caption-word", key: "Jett", value: "{}" }, 0, How::Own, NOW)
            .unwrap();
        assert!(b.learn_list().unwrap().is_empty(), "seen, not listed");
        assert_eq!(b.learn_add(&added("v1", "x.mp4", "Valorant", false), NOW).unwrap(), id);
        let l = &b.learn_list().unwrap()[0];
        assert_eq!((l.game.as_str(), l.own), ("Valorant", false));
        assert_eq!(b.db.query_row("SELECT count(*) FROM evidence", [], |r| r.get::<_, i64>(0)).unwrap(), 0);
        b.forget_video(id).unwrap();
        assert!(b.learn_list().unwrap().is_empty(), "Forget this video");
    }

    #[test]
    fn what_was_learned_is_listed_and_kept_when_the_video_goes() {
        let (_d, b) = bank();
        let one = b.learn_add(&added("v1", "a.mp4", "Valorant", false), NOW).unwrap();
        let two = b.learn_add(&added("v2", "b.mp4", "Valorant", false), NOW).unwrap();
        let fact = |key| Fact { subject: "game:valorant", kind: "voice-line", key, value: "{}" };
        for v in [one, two] {
            b.add(Some(v), fact("spike planted"), 0, How::Inspiration, NOW).unwrap();
        }
        b.add(Some(one), fact("my ult is ready"), 0, How::Inspiration, NOW).unwrap();
        let l = b.learned_from(one).unwrap();
        let keys: Vec<(&str, u32)> = l.iter().map(|f| (f.key.as_str(), f.videos)).collect();
        assert_eq!(keys, [("spike planted", 2), ("my ult is ready", 1)], "most videos first");
        b.wrong(l[1].id, NOW).unwrap();
        assert!(b.learned_from(one).unwrap()[1].wrong);
        assert!(!b.learn_kept(one).unwrap(), "not learned yet");
        b.learn_stage_done(one, stage::ALL).unwrap();
        assert!(b.learn_kept(one).unwrap());
        let row = b.learn_list().unwrap().into_iter().find(|v| v.id == one).unwrap();
        assert_eq!((row.state.as_str(), row.bytes), (state::KEPT, 0));
        assert_eq!(b.learned_from(one).unwrap().len(), 2, "what was learned stays");
        b.learn_stage_state(one, state::READY, "").unwrap();
        b.learn_stage_done(one, stage::ALL).unwrap();
        b.learn_start_over(one).unwrap();
        assert!(!b.choose(one, "Dota 2", true).unwrap());
        assert_eq!(b.learned_from(one).unwrap().len(), 2, "a deleted video's lessons can't be undone by mistake");
        assert_eq!(b.learn_list().unwrap().iter().find(|v| v.id == one).unwrap().state, state::KEPT);
        // Restored from the Recycle Bin and added again: learned, with its file.
        b.learn_add(&added("v1", "a.mp4", "Valorant", false), NOW).unwrap();
        assert_eq!(b.learn_list().unwrap().iter().find(|v| v.id == one).unwrap().state, state::LEARNED);
        assert!(b.learn_to_learn().unwrap().iter().all(|(id, ..)| *id != one), "not learned again");
    }

    #[test]
    fn a_style_is_used_from_three_videos_own_ones_first() {
        let (_d, b) = bank();
        let subject = "game:valorant";
        let mut ids = Vec::new();
        for (i, (own, lead)) in [(false, 1000.0), (false, 9000.0), (true, 3000.0), (false, 2000.0)].iter().enumerate() {
            let id = b.learn_add(&added(&format!("v{i}"), &format!("{i}.mp4"), "Valorant", *own), NOW).unwrap();
            let key = style::key(style::LEAD, id);
            let value = format!(r#"{{"v": {lead}}}"#);
            b.add(Some(id), Fact { subject, kind: crate::kinds::STYLE, key: &key, value: &value }, 0, How::Own, NOW)
                .unwrap();
            ids.push(id);
        }
        let values = b.style_values(subject, style::LEAD).unwrap();
        assert_eq!(values.len(), 4);
        assert!(b.style_values(subject, style::SHOT).unwrap().is_empty());
        assert_eq!(style::pick(&values).unwrap().0, 2500.0, "median of all: one own video isn't enough");
        assert_eq!(style::pick(&values[..2]), None, "two videos");
        let own = [(1, 4000.0, true), (2, 6000.0, true), (3, 5000.0, true), (4, 100.0, false)];
        assert_eq!(style::pick(&own), Some((5000.0, vec![1, 3, 2])), "three own videos: only theirs");
        // This was wrong on one: it isn't used any more.
        b.wrong(values[1].0, NOW).unwrap();
        assert_eq!(b.style_values(subject, style::LEAD).unwrap().len(), 3);
        // A learned video missing the style stage is learned again; one with every stage isn't.
        b.learn_stage_done(ids[0], stage::WORDS).unwrap();
        b.learn_stage_state(ids[0], state::LEARNED, "").unwrap();
        b.learn_stage_done(ids[1], stage::ALL).unwrap();
        let next: Vec<i64> = b.learn_to_learn().unwrap().iter().map(|(id, ..)| *id).collect();
        assert!(next.contains(&ids[0]) && !next.contains(&ids[1]), "{next:?}");
        assert!(b.learn_to_learn().unwrap().iter().any(|v| v.0 == ids[0] && v.3), "said to be learned before");
        // The newest video's style was wrong, then it was forgotten: a new video given its id
        // isn't struck by that.
        let last = *ids.last().unwrap();
        let fact = b.style_values(subject, style::LEAD).unwrap().into_iter().find(|v| v.1 == 2000.0).unwrap().0;
        b.wrong(fact, NOW).unwrap();
        b.forget_video(last).unwrap();
        let again = b.learn_add(&added("v9", "9.mp4", "Valorant", false), NOW).unwrap();
        assert_eq!(again, last, "SQLite gives the newest row's id again");
        let key = style::key(style::LEAD, again);
        b.add(
            Some(again),
            Fact { subject, kind: crate::kinds::STYLE, key: &key, value: r#"{"v": 7}"# },
            0,
            How::Own,
            NOW,
        )
        .unwrap();
        assert!(b.style_values(subject, style::LEAD).unwrap().iter().any(|v| v.1 == 7.0));
    }

    #[test]
    fn the_games_known_most_videos_first() {
        let (_d, b) = bank();
        for (i, g) in ["Dota 2", "Valorant", "valorant", "", "Backsight"].iter().enumerate() {
            let name = format!("{g} 2026-11-0{} 10.00.00.mkv", i + 1);
            b.video(&Video { ident: format!("v{i}"), name, game: (*g).into(), own: true }, NOW).unwrap();
        }
        // A file not named by Backsight: its "game" is just its name.
        b.video(&Video { ident: "x".into(), name: "gameplay.mp4".into(), game: "gameplay".into(), own: false }, NOW)
            .unwrap();
        let games = b.games();
        assert_eq!(games.len(), 2, "{games:?}");
        assert!(games[0].eq_ignore_ascii_case("valorant"), "{games:?}");
        b.learn_add(&added("y", "y.mp4", "Rust", false), NOW).unwrap();
        assert!(b.games().contains(&"Rust".to_owned()), "a game the user chose");
    }

    #[test]
    fn a_video_with_no_guess_is_not_chosen_until_the_user_types_its_game() {
        let (_d, b) = bank();
        let id = b.learn_add(&added("v1", "a.mp4", "", false), NOW).unwrap();
        assert_eq!(b.chosen("a.mp4"), None, "its name is used until then");
        assert!(b.games().is_empty());
        // Seen before by a search: its guess and what was learned under it stay.
        let seen = Video { ident: "v2".into(), name: "b.mp4".into(), game: "b".into(), own: true };
        let seen_id = b.video(&seen, NOW).unwrap();
        b.add(
            Some(seen_id),
            Fact { subject: "game:b", kind: "caption-word", key: "Jett", value: "{}" },
            0,
            How::Own,
            NOW,
        )
        .unwrap();
        b.learn_add(&added("v2", "b.mp4", "", false), NOW + 1).unwrap();
        assert_eq!(b.db.query_row("SELECT count(*) FROM evidence", [], |r| r.get::<_, i64>(0)).unwrap(), 1);
        let listed = b.learn_list().unwrap();
        assert_eq!(listed[0].id, seen_id, "added now: listed first");
        assert_eq!(listed[0].added_ms, NOW + 1);
        assert!(b.choose(id, "Valorant", false).unwrap());
        assert_eq!(b.chosen("a.mp4"), Some(("Valorant".into(), false)));
    }

    #[test]
    fn a_link_waits_downloads_and_becomes_its_file() {
        let (_d, b) = bank();
        let url = "https://www.youtube.com/watch?v=RvKwNAgp9sE";
        let id = b.learn_add_link(url, NOW).unwrap();
        assert_eq!(b.learn_add_link(url, NOW + 1).unwrap(), id, "the same link once");
        assert_eq!(b.learn_to_download().unwrap(), [(id, url.to_owned())]);
        let l = &b.learn_list().unwrap()[0];
        assert_eq!((l.state.as_str(), l.own, l.game.as_str(), l.title.as_str()), (state::WAITING, false, "", url));
        b.learn_titled(id, "SWIFTPLAY BREEZE VALORANT Full Gameplay!", "Valorant").unwrap();
        b.learn_state(id, state::FAILED, "Stopped.").unwrap();
        assert!(b.learn_to_download().unwrap().is_empty(), "a failed one waits for Try again");
        b.learn_add_link(url, NOW + 2).unwrap();
        assert_eq!(b.learn_list().unwrap()[0].error, "", "tried again");
        let file = Added {
            ident: "file1",
            path: r"D:\L.mp4",
            name: "v.mp4",
            title: "",
            source_url: "",
            game: "",
            own: false,
            bytes: 9,
        };
        assert_eq!(b.learn_downloaded(id, &file, NOW + 3).unwrap(), id);
        let l = &b.learn_list().unwrap()[0];
        assert_eq!(
            (l.state.as_str(), l.path.as_str(), l.bytes, l.game.as_str()),
            (state::READY, r"D:\L.mp4", 9, "Valorant")
        );
        assert_eq!(l.source_url, url);
        assert!(b.learn_has_link(url), "downloaded: not downloaded again");
        assert!(!b.learn_has_link("https://example.com/other"));
        assert_eq!(b.chosen(r"D:\L.mp4"), Some(("Valorant".into(), false)));
        // The same file known before: that row takes the link.
        let url2 = "https://example.com/v2";
        let seen =
            b.video(&Video { ident: "file2".into(), name: "x.mp4".into(), game: "x".into(), own: true }, NOW).unwrap();
        let id2 = b.learn_add_link(url2, NOW).unwrap();
        let file2 = Added { ident: "file2", path: "x.mp4", ..file };
        assert_eq!(b.learn_downloaded(id2, &file2, NOW + 4).unwrap(), seen);
        assert_eq!(b.learn_list().unwrap().iter().filter(|v| v.source_url == url2).count(), 1);
    }

    #[test]
    fn the_game_is_guessed_from_the_title_as_whole_words() {
        let known = ["Valorant".to_owned(), "Dota 2".into(), "Dota".into(), "Rust".into()];
        let g = |t: &str| guess_game(t, &known);
        assert_eq!(g("Valorant: Chamber Bind Full Gameplay (No Commentary)").as_deref(), Some("Valorant"));
        assert_eq!(g("DOTA 2 - pudge hooks").as_deref(), Some("Dota 2"), "the longest");
        assert_eq!(g("Trusty tips"), None, "not inside a word");
        assert_eq!(g("Rust."), Some("Rust".into()));
        assert_eq!(guess_game("anything", &["".into()]), None);
        assert_eq!(g("İstanbul vlog"), None, "lowercasing that changes length doesn't break it");
    }

    #[test]
    fn a_video_is_learned_in_stages_stopped_resumed_and_started_over() {
        let (_d, b) = bank();
        let id = b.learn_add(&added("f1", r"D:1.mp4", "", false), NOW).unwrap();
        assert!(b.learn_to_learn().unwrap().is_empty(), "no game chosen: nothing to learn yet");
        b.choose(id, "Valorant", false).unwrap();
        assert_eq!(b.learn_to_learn().unwrap(), [(id, r"D:1.mp4".to_owned(), 0, false)]);
        // Download states never touch a file's row, learning states never a link's.
        b.learn_state(id, state::FAILED, "You stopped the download.").unwrap();
        let link = b.learn_add_link("https://example.com/w", NOW).unwrap();
        b.learn_stage_state(link, state::LEARNING, "").unwrap();
        let st = |id| b.learn_list().unwrap().into_iter().find(|v| v.id == id).unwrap();
        assert_eq!((st(id).state, st(link).state), (state::READY.into(), state::WAITING.into()));
        b.learn_stage_state(id, state::LEARNING, "").unwrap();
        assert_eq!(b.learn_to_learn().unwrap().len(), 1, "cut off by a quit: picked up again");
        let fact =
            || Fact { subject: "game:valorant", kind: crate::kinds::VOICE_LINE, key: "spike planted", value: "{}" };
        assert!(b.add(Some(id), fact(), 1_000, How::Inspiration, NOW).unwrap());
        b.learn_stage_state(id, state::STOPPED, "").unwrap();
        assert!(b.learn_to_learn().unwrap().is_empty(), "stopped: waits for Resume");
        b.learn_stage_state(id, state::READY, "").unwrap();
        b.learn_stage_done(id, stage::WORDS).unwrap();
        assert_eq!(st(id).state, state::READY, "one stage of two: not learned yet");
        b.learn_stage_done(id, stage::STYLE).unwrap();
        assert_eq!((st(id).state, st(id).stages_done), (state::LEARNED.into(), stage::ALL));
        assert!(b.learn_to_learn().unwrap().is_empty());
        b.learn_start_over(id).unwrap();
        assert_eq!((st(id).state, st(id).stages_done), (state::READY.into(), 0));
        assert!(b.add(Some(id), fact(), 1_000, How::Inspiration, NOW).unwrap(), "its evidence went: new again");
        // A new game: learned again.
        b.learn_stage_done(id, stage::ALL).unwrap();
        b.choose(id, "Valorant", false).unwrap();
        assert_eq!(st(id).state, state::LEARNED, "the same choice keeps it");
        b.choose(id, "Overwatch 2", false).unwrap();
        assert_eq!((st(id).state, st(id).stages_done), (state::READY.into(), 0));
        // Cut off after its words (ready again), then a new game: its words are learned again.
        b.learn_stage_done(id, stage::WORDS).unwrap();
        b.choose(id, "Dota 2", false).unwrap();
        assert_eq!((st(id).state, st(id).stages_done), (state::READY.into(), 0));
        // Failed at the style stage, then a new game: ready to be learned again from the start.
        b.learn_stage_done(id, stage::WORDS).unwrap();
        b.learn_stage_state(id, state::FAILED, "x").unwrap();
        b.choose(id, "Valorant", false).unwrap();
        assert_eq!((st(id).state, st(id).stages_done), (state::READY.into(), 0));
    }
}
