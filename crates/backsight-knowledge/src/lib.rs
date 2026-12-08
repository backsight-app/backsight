//! The knowledge bank (ADR 0022): what Backsight learned from the user's videos, in one local
//! SQLite file (`%APPDATA%\Backsight\knowledge.db`). Videos it learned from, facts (a subject such
//! as a game, a kind, a key and a small value), the evidence behind each fact (which video, when in
//! it, and how it was learned, which sets its weight) and the user's "This was wrong" corrections.
//! Pure Rust and SQLite: it reads no game and calls nothing of Windows.
//!
//! Strength: the weights of a fact's evidence (a fix 5, a choice kept 3, measured in the user's own
//! video 1, in someone else's 0.5), halved for every 90 days the fact wasn't seen again. A fact
//! steers only from [`MIN_STRENGTH`] from [`MIN_VIDEOS`] videos, never once corrected, and facts
//! from other creators' videos only count where the user's own videos say nothing of that kind.

pub mod brief;
pub mod game;
pub mod hud;
pub mod learn;
pub mod words;

pub use game::{game_of, inside};
pub use rusqlite;

use rusqlite::{Connection, ErrorCode, OptionalExtension, params};
use serde::{Deserialize, Serialize};
use std::{
    fs, io,
    path::{Path, PathBuf},
    time::{Duration, UNIX_EPOCH},
};

/// The schema this Backsight writes. A file of a newer one is left alone.
pub const VERSION: i64 = 2;
/// `MIGRATIONS[n]` takes a file of version `n` to `n + 1`. Never change one once released: add one.
const MIGRATIONS: &[&str] = &[
    "
    CREATE TABLE meta (key TEXT PRIMARY KEY, value TEXT NOT NULL);
    CREATE TABLE videos (
        id INTEGER PRIMARY KEY,
        ident TEXT NOT NULL UNIQUE,
        name TEXT NOT NULL,
        game TEXT NOT NULL,
        own INTEGER NOT NULL,
        added_ms INTEGER NOT NULL
    );
    CREATE TABLE facts (
        id INTEGER PRIMARY KEY,
        subject TEXT NOT NULL,
        kind TEXT NOT NULL,
        key TEXT NOT NULL,
        value TEXT NOT NULL,
        first_ms INTEGER NOT NULL,
        last_ms INTEGER NOT NULL,
        UNIQUE (subject, kind, key)
    );
    CREATE TABLE evidence (
        id INTEGER PRIMARY KEY,
        fact_id INTEGER NOT NULL REFERENCES facts(id) ON DELETE CASCADE,
        video_id INTEGER REFERENCES videos(id) ON DELETE CASCADE,
        at_ms INTEGER NOT NULL,
        how TEXT NOT NULL,
        seen_ms INTEGER NOT NULL,
        UNIQUE (fact_id, video_id, at_ms, how)
    );
    CREATE INDEX evidence_seen ON evidence (seen_ms);
    CREATE INDEX evidence_video ON evidence (video_id);
    CREATE TABLE corrections (
        id INTEGER PRIMARY KEY,
        subject TEXT NOT NULL,
        kind TEXT NOT NULL,
        key TEXT NOT NULL,
        made_ms INTEGER NOT NULL,
        UNIQUE (subject, kind, key)
    );
    CREATE TABLE fixes (
        video_id INTEGER NOT NULL REFERENCES videos(id) ON DELETE CASCADE,
        sheet TEXT NOT NULL,
        unticks INTEGER NOT NULL,
        edges INTEGER NOT NULL,
        titles INTEGER NOT NULL,
        captions INTEGER NOT NULL,
        crops INTEGER NOT NULL,
        at_ms INTEGER NOT NULL,
        PRIMARY KEY (video_id, sheet)
    );
",
    "
    -- The Learn page (ADR 0024): a video added there, its game and whose it is chosen by the user.
    ALTER TABLE videos ADD COLUMN chosen INTEGER NOT NULL DEFAULT 0;
    ALTER TABLE videos ADD COLUMN path TEXT NOT NULL DEFAULT '';
    ALTER TABLE videos ADD COLUMN title TEXT NOT NULL DEFAULT '';
    ALTER TABLE videos ADD COLUMN source_url TEXT NOT NULL DEFAULT '';
    ALTER TABLE videos ADD COLUMN bytes INTEGER NOT NULL DEFAULT 0;
    ALTER TABLE videos ADD COLUMN state TEXT NOT NULL DEFAULT '';
    ALTER TABLE videos ADD COLUMN stages_done INTEGER NOT NULL DEFAULT 0;
    ALTER TABLE videos ADD COLUMN error TEXT NOT NULL DEFAULT '';
    CREATE INDEX videos_path ON videos (path COLLATE NOCASE) WHERE chosen = 1;
",
];

/// A fact steers from this strength, from at least [`MIN_VIDEOS`] videos (start values, ADR 0022).
pub const MIN_STRENGTH: f64 = 3.0;
pub const MIN_VIDEOS: usize = 2;
/// A fact's strength halves every this many days it isn't seen again.
pub const HALF_LIFE_DAYS: f64 = 90.0;
const DAY_MS: f64 = 86_400_000.0;
/// A copy (`knowledge.db.bak`) is taken this often, and before every migration.
const BACKUP_EVERY_MS: u64 = 7 * 86_400_000;

/// What facts are about.
pub mod kinds {
    /// A phrase the game says (key: the normalised phrase).
    pub const VOICE_LINE: &str = "voice-line";
    /// A name often said in a game (key: the word as written), for the caption model's prompt.
    pub const CAPTION_WORD: &str = "caption-word";
    /// The game's still overlay (key `map`; the map is an image beside the bank).
    pub const HUD: &str = "hud-area";
    /// The kind of video the user chose for a game (key: the `videoKinds` value).
    pub const VIDEO_KIND: &str = "video-kind";
    /// One measure of one short video's style (key `<measure>:v<video id>`, value `{"v": number}`):
    /// see [`crate::learn::style`].
    pub const STYLE: &str = "style";
}

/// The subject of a game's facts.
pub fn game_subject(game: &str) -> String {
    format!("game:{}", game.trim().to_lowercase())
}

/// How a fact was learned, which sets its weight.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum How {
    /// The user fixed or chose it.
    Fix,
    /// A choice kept: a pick made into a short.
    Kept,
    /// Measured in the user's own video.
    Own,
    /// Measured in someone else's video.
    Inspiration,
}

impl How {
    pub fn weight(self) -> f64 {
        match self {
            How::Fix => 5.0,
            How::Kept => 3.0,
            How::Own => 1.0,
            How::Inspiration => 0.5,
        }
    }

    fn tag(self) -> &'static str {
        match self {
            How::Fix => "fix",
            How::Kept => "kept",
            How::Own => "own",
            How::Inspiration => "inspiration",
        }
    }

    fn from_tag(tag: &str) -> Option<How> {
        [How::Fix, How::Kept, How::Own, How::Inspiration].into_iter().find(|h| h.tag() == tag)
    }

    /// `how` for someone else's video: inspiration, whatever it was.
    pub fn of(own: bool, how: How) -> How {
        if own { how } else { How::Inspiration }
    }
}

/// One fact to add evidence to.
#[derive(Debug, Clone, Copy)]
pub struct Fact<'a> {
    pub subject: &'a str,
    pub kind: &'a str,
    pub key: &'a str,
    /// Small JSON; the newest evidence's value is kept.
    pub value: &'a str,
}

/// A video learned from.
#[derive(Debug, Clone, PartialEq)]
pub struct Video {
    /// [`ident`]: the same file moved or renamed is the same video.
    pub ident: String,
    /// Its file name, never the folder.
    pub name: String,
    pub game: String,
    /// The user's own (in the clips folder, or made by Backsight), else inspiration.
    pub own: bool,
}

/// A fact strong enough to steer.
#[derive(Debug, Clone, PartialEq)]
pub struct Strong {
    pub id: i64,
    pub key: String,
    pub value: String,
    pub strength: f64,
    pub videos: usize,
    pub last_ms: u64,
}

/// One thing the bank changed, said in plain words, with the facts behind it for "This was wrong".
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Used {
    pub text: String,
    pub facts: Vec<i64>,
}

/// What the user still fixed in one sheet (principle 6 of the plan).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Fixes {
    pub unticks: u32,
    pub edges: u32,
    pub titles: u32,
    pub captions: u32,
}

/// Why there is no bank to use.
#[derive(Debug, PartialEq)]
pub enum Unavailable {
    /// Written by a newer Backsight: left alone.
    Newer(i64),
    /// It couldn't be opened or read; the reason (logged detail).
    Failed(String),
}

/// The size and modified time of `path` and a hash of its first and last MiB: the same file moved
/// or renamed is known again, an edited one is a new video.
pub fn ident(path: &Path) -> io::Result<String> {
    use std::io::{Read, Seek, SeekFrom};
    const MIB: u64 = 1 << 20;
    let mut f = fs::File::open(path)?;
    let meta = f.metadata()?;
    let size = meta.len();
    let modified = meta.modified()?.duration_since(UNIX_EPOCH).map_or(0, |d| d.as_millis() as u64);
    let mut hash = Fnv::new();
    let mut buf = vec![0; MIB.min(size) as usize];
    f.read_exact(&mut buf)?;
    hash.add(&buf);
    if size > MIB {
        f.seek(SeekFrom::Start(size - MIB.min(size - MIB)))?;
        buf.resize(MIB.min(size - MIB) as usize, 0);
        f.read_exact(&mut buf)?;
        hash.add(&buf);
    }
    Ok(format!("{size}-{modified}-{:016x}", hash.0))
}

/// FNV-1a, 64 bits: stable across versions, enough to tell videos apart.
struct Fnv(u64);

impl Fnv {
    fn new() -> Self {
        Fnv(0xcbf2_9ce4_8422_2325)
    }
    fn add(&mut self, bytes: &[u8]) {
        self.0 = bytes.iter().fold(self.0, |h, &b| (h ^ u64::from(b)).wrapping_mul(0x100_0000_01b3));
    }
}

/// A short, stable name for `text` (a file name per game).
pub fn short_hash(text: &str) -> String {
    let mut h = Fnv::new();
    h.add(text.as_bytes());
    format!("{:016x}", h.0)
}

/// `%APPDATA%\Backsight\knowledge.db`.
pub fn default_path() -> Option<PathBuf> {
    backsight_config::app_dir().ok().map(|d| d.join("knowledge.db"))
}

/// The size cap in `settings` (`shorts.knowledge_mb`), in bytes.
pub fn cap_bytes(settings: &backsight_config::Settings) -> u64 {
    settings.shorts.knowledge_mb.saturating_mul(1_000_000)
}

/// What the caption model is told and leaves out for `video`: the names and voice lines known for
/// its game. Read from an existing bank only (captions never make one); empty without one.
pub fn for_captions(video: &Path) -> brief::Brief {
    let settings = backsight_config::Settings::load().unwrap_or_default();
    let Some(bank) = default_path().and_then(|p| Bank::open_existing(&p, now_ms())) else {
        return brief::Brief::default();
    };
    let chosen = bank.chosen(&video.to_string_lossy()).map(|(game, _)| game);
    let game = chosen.unwrap_or_else(|| game_of(video, &settings.general.video_dir().unwrap_or_default()));
    brief::Brief::of(&bank, &game, now_ms())
}

pub fn now_ms() -> u64 {
    std::time::SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_millis() as u64)
}

/// The bank, open.
pub struct Bank {
    db: Connection,
}

/// Whether an error means the file isn't a whole SQLite database.
fn busy(e: &rusqlite::Error) -> bool {
    matches!(e.sqlite_error_code(), Some(ErrorCode::DatabaseBusy | ErrorCode::DatabaseLocked))
}

fn damaged(e: &rusqlite::Error) -> bool {
    matches!(e.sqlite_error_code(), Some(ErrorCode::NotADatabase | ErrorCode::DatabaseCorrupt))
}

/// Deletes copies of `path` that a process killed while copying left (`<name>.bak.<pid>.part`),
/// once an hour old: a copy being made now is younger.
fn sweep_parts(path: &Path) {
    let (Some(dir), Some(name)) = (path.parent(), path.file_name()) else { return };
    let start = format!("{}.bak.", name.to_string_lossy());
    for e in fs::read_dir(dir).into_iter().flatten().flatten() {
        let n = e.file_name().to_string_lossy().into_owned();
        let old = e.metadata().and_then(|m| m.modified()).ok().and_then(|t| t.elapsed().ok());
        if n.starts_with(&start) && n.ends_with(".part") && old.is_some_and(|a| a.as_secs() > 3600) {
            let _ = fs::remove_file(e.path());
        }
    }
}

/// `path` with `suffix` added to its name.
fn with_suffix(path: &Path, suffix: &str) -> PathBuf {
    let mut p = path.as_os_str().to_owned();
    p.push(suffix);
    PathBuf::from(p)
}

/// Moves a damaged bank (with its write-ahead log) aside as `knowledge.db.damaged` (or `.damaged.2`
/// …, never over an earlier one), so a new one can start, and its last good copy beside it
/// (`knowledge.db.damaged.bak`), so the new bank's weekly copy never replaces it. Returns where it went.
fn set_aside(path: &Path) -> io::Result<PathBuf> {
    let aside = (1..1000)
        .map(|n| with_suffix(path, &if n == 1 { ".damaged".to_owned() } else { format!(".damaged.{n}") }))
        .find(|p| !p.exists())
        .ok_or_else(|| io::Error::other("too many damaged banks"))?;
    fs::rename(path, &aside)?;
    for log in ["-wal", "-shm", ".bak"] {
        let from = with_suffix(path, log);
        if from.exists() {
            fs::rename(&from, with_suffix(&aside, log))?;
        }
    }
    Ok(aside)
}

impl Bank {
    /// Opens the bank at `path`, made when missing, upgraded when older (after a copy to
    /// `knowledge.db.bak`), kept under `cap_bytes` (oldest evidence first) and copied once a week.
    /// A file that isn't a database is set aside and a new one started; one from a newer Backsight
    /// is left alone.
    pub fn open(path: &Path, cap_bytes: u64, now_ms: u64) -> Result<Bank, Unavailable> {
        Bank::open_with(path, Some(cap_bytes), now_ms)
    }

    /// [`Bank::open`] without the weekly copy and the size cap, for quick reads and small notes
    /// (the window, the captions process): the background jobs that feed the bank do those.
    pub fn open_light(path: &Path, now_ms: u64) -> Result<Bank, Unavailable> {
        Bank::open_with(path, None, now_ms)
    }

    fn open_with(path: &Path, cap_bytes: Option<u64>, now_ms: u64) -> Result<Bank, Unavailable> {
        let copy = cap_bytes.is_some();
        // Some steps of an open (the switch to WAL) fail at once instead of waiting while another
        // connection opens or migrates the same file: try again for a few seconds.
        let mut opened = Bank::open_as_is(path, now_ms, copy);
        for _ in 0..50 {
            if !matches!(&opened, Err(Err(e)) if busy(e)) {
                break;
            }
            std::thread::sleep(Duration::from_millis(100));
            opened = Bank::open_as_is(path, now_ms, copy);
        }
        match opened {
            Err(Err(e)) if damaged(&e) => {
                let aside = set_aside(path).map_err(|io| Unavailable::Failed(format!("{e}; not set aside: {io}")))?;
                tracing::warn!("knowledge: {} was damaged ({e}); set aside as {}", path.display(), aside.display());
                Bank::open_as_is(path, now_ms, copy).map_err(|e| match e {
                    Ok(u) => u,
                    Err(e) => Unavailable::Failed(e.to_string()),
                })
            }
            Err(Err(e)) => Err(Unavailable::Failed(e.to_string())),
            Err(Ok(u)) => Err(u),
            Ok(bank) => {
                if let Some(cap) = cap_bytes {
                    bank.keep_under(cap, now_ms);
                }
                Ok(bank)
            }
        }
    }

    /// Opens an existing bank only, lightly (reading it for captions never makes one).
    pub fn open_existing(path: &Path, now_ms: u64) -> Option<Bank> {
        path.is_file().then(|| Bank::open_light(path, now_ms).ok()).flatten()
    }

    /// `copy`: take the weekly copy when it is due.
    fn open_as_is(path: &Path, now_ms: u64, copy: bool) -> Result<Bank, Result<Unavailable, rusqlite::Error>> {
        let db = Connection::open(path).map_err(Err)?;
        db.busy_timeout(Duration::from_secs(10)).map_err(Err)?;
        let version: i64 = db.pragma_query_value(None, "user_version", |r| r.get(0)).map_err(Err)?;
        // Before reading the schema: a newer Backsight's tables may not parse here, which would
        // look like damage and set its bank aside.
        if version > VERSION {
            return Err(Ok(Unavailable::Newer(version)));
        }
        // Reads the schema: a file that isn't a database fails here.
        db.query_row("SELECT count(*) FROM sqlite_master", [], |r| r.get::<_, i64>(0)).map_err(Err)?;
        db.pragma_update(None, "journal_mode", "WAL").map_err(Err)?;
        db.pragma_update(None, "synchronous", "NORMAL").map_err(Err)?;
        db.pragma_update(None, "foreign_keys", "ON").map_err(Err)?;
        let bank = Bank { db };
        if version < VERSION {
            if version > 0 {
                bank.backup(path, now_ms).map_err(Err)?;
            }
            bank.migrate().map_err(Err)?;
            // A new bank has nothing to copy yet; copying it would replace a good older copy.
            if version == 0 && bank.meta("backup_ms").is_none() {
                bank.set_meta("backup_ms", &now_ms.to_string()).map_err(Err)?;
            }
        }
        let last: u64 = bank.meta("backup_ms").and_then(|v| v.parse().ok()).unwrap_or(0);
        if copy
            && now_ms.saturating_sub(last) >= BACKUP_EVERY_MS
            && let Err(e) = bank.backup(path, now_ms)
        {
            tracing::warn!("knowledge: no weekly copy of {}: {e}", path.display());
        }
        Ok(bank)
    }

    /// Runs the migrations this file hasn't had, in one transaction (another process may be
    /// opening it at the same time: the second finds it done).
    fn migrate(&self) -> rusqlite::Result<()> {
        self.db.execute_batch("BEGIN IMMEDIATE")?;
        let run = || -> rusqlite::Result<()> {
            let version: i64 = self.db.pragma_query_value(None, "user_version", |r| r.get(0))?;
            for (n, step) in MIGRATIONS.iter().enumerate().skip(version.max(0) as usize) {
                self.db.execute_batch(step)?;
                self.db.pragma_update(None, "user_version", n as i64 + 1)?;
            }
            Ok(())
        };
        match run() {
            Ok(()) => self.db.execute_batch("COMMIT"),
            Err(e) => {
                let _ = self.db.execute_batch("ROLLBACK");
                Err(e)
            }
        }
    }

    /// Copies the whole bank to `knowledge.db.bak` (one kept), through a `.part` file.
    fn backup(&self, path: &Path, now_ms: u64) -> rusqlite::Result<()> {
        let bak = with_suffix(path, ".bak");
        // Its own part per process: two processes opening an older bank at once each take a copy.
        // shortcut: the later copy may already be migrated and replace the older one's; check the
        // copy's version if rolling back to the previous Backsight ever needs it.
        let part = with_suffix(path, &format!(".bak.{}.part", std::process::id()));
        let _ = fs::remove_file(&part);
        sweep_parts(path);
        self.db.execute("VACUUM INTO ?1", [part.to_string_lossy()])?;
        // VACUUM INTO doesn't flush its file: a power cut after the rename could leave a torn copy.
        let io = |e: io::Error| rusqlite::Error::ToSqlConversionFailure(Box::new(e));
        fs::OpenOptions::new().write(true).open(&part).and_then(|f| f.sync_all()).map_err(io)?;
        fs::rename(&part, &bak).map_err(|e| rusqlite::Error::ToSqlConversionFailure(Box::new(e)))?;
        // A file still at version 0 has no meta table yet (backed up before its first migration).
        let _ = self.set_meta("backup_ms", &now_ms.to_string());
        Ok(())
    }

    /// Drops evidence (and facts left with none) while the bank holds more than `cap_bytes`: first
    /// what only one video says (one-off sentences, most of it), oldest first, then the rest; never
    /// what the user chose. The file keeps its size and reuses the room.
    fn keep_under(&self, cap_bytes: u64, now_ms: u64) {
        for _ in 0..20 {
            let used = || -> rusqlite::Result<u64> {
                let pages: i64 = self.db.pragma_query_value(None, "page_count", |r| r.get(0))?;
                let free: i64 = self.db.pragma_query_value(None, "freelist_count", |r| r.get(0))?;
                let size: i64 = self.db.pragma_query_value(None, "page_size", |r| r.get(0))?;
                Ok((pages.saturating_sub(free) * size).max(0) as u64)
            };
            match used() {
                Ok(bytes) if bytes > cap_bytes => {}
                _ => return,
            }
            let fix = How::Fix.tag();
            let total: i64 =
                self.db.query_row("SELECT count(*) FROM evidence WHERE how != ?1", [fix], |r| r.get(0)).unwrap_or(0);
            if total == 0 {
                return;
            }
            let dropped = self.db.execute(
                "DELETE FROM evidence WHERE id IN (SELECT e.id FROM evidence e WHERE e.how != ?2
                 ORDER BY e.fact_id IN (SELECT fact_id FROM evidence GROUP BY fact_id
                                        HAVING count(DISTINCT video_id) > 1),
                     e.seen_ms, e.id LIMIT ?1)",
                params![(total / 10).max(1), fix],
            );
            if dropped.is_err() || self.drop_orphans().is_err() {
                return;
            }
            tracing::info!("knowledge: over its size limit, the oldest evidence was dropped ({now_ms})");
        }
    }

    fn drop_orphans(&self) -> rusqlite::Result<usize> {
        self.db.execute("DELETE FROM facts WHERE NOT EXISTS (SELECT 1 FROM evidence e WHERE e.fact_id = facts.id)", [])
    }

    pub fn meta(&self, key: &str) -> Option<String> {
        self.db.query_row("SELECT value FROM meta WHERE key = ?1", [key], |r| r.get(0)).optional().ok().flatten()
    }

    pub fn set_meta(&self, key: &str, value: &str) -> rusqlite::Result<()> {
        self.db.execute(
            "INSERT INTO meta (key, value) VALUES (?1, ?2) ON CONFLICT(key) DO UPDATE SET value = ?2",
            [key, value],
        )?;
        Ok(())
    }

    /// The video's row (added when new; its game and whose it is follow the latest call).
    pub fn video(&self, v: &Video, now_ms: u64) -> rusqlite::Result<i64> {
        self.db.query_row(
            // A game and owner the user chose on the Learn page are never replaced by a guess.
            "INSERT INTO videos (ident, name, game, own, added_ms) VALUES (?1, ?2, ?3, ?4, ?5)
             ON CONFLICT(ident) DO UPDATE SET name = ?2,
                 game = CASE WHEN chosen = 1 THEN game ELSE ?3 END,
                 own = CASE WHEN chosen = 1 THEN own ELSE ?4 END
             RETURNING id",
            params![v.ident, v.name, v.game, v.own, now_ms as i64],
            |r| r.get(0),
        )
    }

    /// Adds evidence for `fact`: `video` (`None`: brought over from an older file), `at_ms` into it,
    /// learned `how`. The same evidence twice adds nothing. Returns whether it was new.
    pub fn add(&self, video: Option<i64>, fact: Fact, at_ms: u64, how: How, now_ms: u64) -> rusqlite::Result<bool> {
        let now = now_ms as i64;
        let id: i64 = self.db.query_row(
            "INSERT INTO facts (subject, kind, key, value, first_ms, last_ms) VALUES (?1, ?2, ?3, ?4, ?5, ?5)
             ON CONFLICT(subject, kind, key) DO UPDATE SET value = value RETURNING id",
            params![fact.subject, fact.kind, fact.key, fact.value, now],
            |r| r.get(0),
        )?;
        // NULL videos never clash in a UNIQUE index: brought-over evidence is checked by hand.
        let there: bool = video.is_none()
            && self.db.query_row(
                "SELECT EXISTS (SELECT 1 FROM evidence WHERE fact_id = ?1 AND video_id IS NULL AND at_ms = ?2 AND how = ?3)",
                params![id, at_ms as i64, how.tag()],
                |r| r.get(0),
            )?;
        let added = !there
            && self.db.execute(
                "INSERT OR IGNORE INTO evidence (fact_id, video_id, at_ms, how, seen_ms) VALUES (?1, ?2, ?3, ?4, ?5)",
                params![id, video, at_ms as i64, how.tag(), now],
            )? == 1;
        if added {
            self.db.execute(
                "UPDATE facts SET value = ?2, last_ms = max(last_ms, ?3) WHERE id = ?1",
                params![id, fact.value, now],
            )?;
        }
        Ok(added)
    }

    /// The facts of `subject` and `kind` strong enough to steer at `now_ms`, strongest first (the
    /// newer first on a tie): never a corrected one, and from other creators' videos only when the
    /// user's own say nothing of this kind.
    pub fn strong(&self, subject: &str, kind: &str, now_ms: u64) -> Vec<Strong> {
        let mut all = self.weighed(subject, kind, now_ms).unwrap_or_else(|e| {
            tracing::warn!("knowledge: can't read {kind} facts: {e}");
            Vec::new()
        });
        all.retain(|w| !w.corrected);
        let own = all.iter().any(|w| w.own.0 > 0.0);
        let mut out: Vec<Strong> = all
            .into_iter()
            .map(|w| {
                let (strength, videos) = if own { w.own } else { w.other };
                Strong { id: w.id, key: w.key, value: w.value, strength, videos, last_ms: w.last_ms }
            })
            // The bar fades with the fact for its first half-life: one just strong enough steers for
            // 90 days without being seen again, a stronger one longer (the tiny sum is rounding).
            .filter(|s| s.strength + 1e-9 >= MIN_STRENGTH * fade(now_ms, s.last_ms).max(0.5) && s.videos >= MIN_VIDEOS)
            .collect();
        out.sort_by(|a, b| b.strength.total_cmp(&a.strength).then(b.last_ms.cmp(&a.last_ms)).then(a.key.cmp(&b.key)));
        out
    }

    /// The one fact of a kind with one answer (a caption style for a game): the strongest, the
    /// newer on a tie.
    pub fn strongest(&self, subject: &str, kind: &str, now_ms: u64) -> Option<Strong> {
        self.strong(subject, kind, now_ms).into_iter().next()
    }

    /// The fact of `subject` and `kind` seen last, not corrected, whatever its strength: for what
    /// the user chose themselves (the kind of video), where the last choice counts.
    pub fn latest(&self, subject: &str, kind: &str) -> Option<(i64, String)> {
        self.db
            .query_row(
                "SELECT f.id, f.key FROM facts f WHERE f.subject = ?1 AND f.kind = ?2 AND NOT EXISTS
                 (SELECT 1 FROM corrections c WHERE c.subject = f.subject AND c.kind = f.kind AND c.key = f.key)
                 ORDER BY f.last_ms DESC, (SELECT max(e.id) FROM evidence e WHERE e.fact_id = f.id) DESC LIMIT 1",
                [subject, kind],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()
            .ok()
            .flatten()
    }

    /// Each fact's strength from the user's own videos and from others', faded, with its videos.
    fn weighed(&self, subject: &str, kind: &str, now_ms: u64) -> rusqlite::Result<Vec<Weighed>> {
        let mut q = self.db.prepare_cached(
            "SELECT f.id, f.key, f.value, f.last_ms,
                    EXISTS (SELECT 1 FROM corrections c WHERE c.subject = f.subject AND c.kind = f.kind AND c.key = f.key),
                    e.how, e.video_id
             FROM facts f JOIN evidence e ON e.fact_id = f.id
             WHERE f.subject = ?1 AND f.kind = ?2 ORDER BY f.id",
        )?;
        let rows = q.query_map([subject, kind], |r| {
            Ok((
                r.get::<_, i64>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, String>(2)?,
                r.get::<_, i64>(3)?,
                r.get::<_, bool>(4)?,
                r.get::<_, String>(5)?,
                r.get::<_, Option<i64>>(6)?,
            ))
        })?;
        let mut out: Vec<Weighed> = Vec::new();
        let mut videos: (Vec<Option<i64>>, Vec<Option<i64>>) = (Vec::new(), Vec::new());
        for row in rows {
            let (id, key, value, last_ms, corrected, how, video) = row?;
            if out.last().is_none_or(|w| w.id != id) {
                videos = (Vec::new(), Vec::new());
                out.push(Weighed {
                    id,
                    key,
                    value,
                    last_ms: last_ms.max(0) as u64,
                    corrected,
                    own: (0.0, 0),
                    other: (0.0, 0),
                });
            }
            let Some(how) = How::from_tag(&how) else { continue };
            let w = out.last_mut().expect("pushed");
            let fade = fade(now_ms, w.last_ms);
            let (side, seen) =
                if how == How::Inspiration { (&mut w.other, &mut videos.1) } else { (&mut w.own, &mut videos.0) };
            side.0 += how.weight() * fade;
            if !seen.contains(&video) {
                seen.push(video);
                side.1 += 1;
            }
        }
        Ok(out)
    }

    /// At how many different seconds (into its videos) fact `id` was seen.
    pub fn times_heard(&self, id: i64) -> usize {
        self.db
            .query_row("SELECT count(DISTINCT at_ms / 1000) FROM evidence WHERE fact_id = ?1", [id], |r| {
                r.get::<_, i64>(0)
            })
            .map_or(0, |n| n.max(0) as usize)
    }

    /// "This was wrong": stores a correction for fact `id`, which stops it steering at once.
    /// `false` when fact `id` is no longer in the bank (dropped by the size cap or forgotten).
    pub fn wrong(&self, id: i64, now_ms: u64) -> rusqlite::Result<bool> {
        let n = self.db.execute(
            "INSERT INTO corrections (subject, kind, key, made_ms) SELECT subject, kind, key, ?2 FROM facts WHERE id = ?1
             ON CONFLICT(subject, kind, key) DO UPDATE SET made_ms = ?2",
            params![id, now_ms as i64],
        )?;
        Ok(n > 0)
    }

    /// The user chose fact `subject`/`kind`/`key` again: an earlier "This was wrong" of it no longer holds.
    pub fn unwrong(&self, subject: &str, kind: &str, key: &str) -> rusqlite::Result<()> {
        self.db
            .execute("DELETE FROM corrections WHERE subject = ?1 AND kind = ?2 AND key = ?3", [subject, kind, key])?;
        Ok(())
    }

    /// Runs `f` in one transaction (many facts from one video written at once); rolled back on an error.
    pub fn in_one<T>(&self, f: impl FnOnce(&Bank) -> rusqlite::Result<T>) -> rusqlite::Result<T> {
        self.db.execute_batch("BEGIN IMMEDIATE")?;
        match f(self) {
            Ok(t) => self.db.execute_batch("COMMIT").map(|()| t),
            Err(e) => {
                let _ = self.db.execute_batch("ROLLBACK");
                Err(e)
            }
        }
    }

    /// Forgets a video: its evidence goes, and every fact left with none.
    pub fn forget_video(&self, video: i64) -> rusqlite::Result<()> {
        self.db.execute("DELETE FROM videos WHERE id = ?1", [video])?;
        // Its style facts are keyed by its id, which a video added later may get.
        self.db.execute(
            "DELETE FROM corrections WHERE kind = ?1 AND key LIKE '%:v' || ?2",
            params![kinds::STYLE, video],
        )?;
        self.drop_orphans()?;
        Ok(())
    }

    /// What the user still fixed in the sheet `sheet` of `video` (counted again on every save).
    pub fn note_fixes(&self, video: i64, sheet: &str, f: Fixes, now_ms: u64) -> rusqlite::Result<()> {
        self.db.execute(
            "INSERT INTO fixes (video_id, sheet, unticks, edges, titles, captions, crops, at_ms) VALUES (?1, ?2, ?3, ?4, ?5, ?6, 0, ?7)
             ON CONFLICT(video_id, sheet) DO UPDATE SET unticks = ?3, edges = ?4, titles = ?5, captions = ?6, at_ms = ?7",
            params![video, sheet, f.unticks, f.edges, f.titles, f.captions, now_ms as i64],
        )?;
        Ok(())
    }

    /// The webcam box was moved for `video`'s sheet `sheet`.
    pub fn note_crop_move(&self, video: i64, sheet: &str, now_ms: u64) -> rusqlite::Result<()> {
        self.db.execute(
            "INSERT INTO fixes (video_id, sheet, unticks, edges, titles, captions, crops, at_ms) VALUES (?1, ?2, 0, 0, 0, 0, 1, ?3)
             ON CONFLICT(video_id, sheet) DO UPDATE SET crops = crops + 1, at_ms = ?3",
            params![video, sheet, now_ms as i64],
        )?;
        Ok(())
    }

    /// Every sheet's fixes, oldest first: `(at_ms, unticks + edges + titles + captions + crops)`.
    pub fn fixes(&self) -> Vec<(u64, u32)> {
        let read = || -> rusqlite::Result<Vec<(u64, u32)>> {
            let mut q = self
                .db
                .prepare("SELECT at_ms, unticks + edges + titles + captions + crops FROM fixes ORDER BY at_ms")?;
            q.query_map([], |r| Ok((r.get::<_, i64>(0)?.max(0) as u64, r.get(1)?)))?.collect()
        };
        read().unwrap_or_default()
    }
}

struct Weighed {
    id: i64,
    key: String,
    value: String,
    last_ms: u64,
    corrected: bool,
    /// Strength and number of videos.
    own: (f64, usize),
    other: (f64, usize),
}

/// How much of its strength a fact last seen at `last_ms` keeps at `now_ms`: half per
/// [`HALF_LIFE_DAYS`].
pub fn fade(now_ms: u64, last_ms: u64) -> f64 {
    0.5f64.powf(now_ms.saturating_sub(last_ms) as f64 / DAY_MS / HALF_LIFE_DAYS)
}

#[cfg(test)]
mod tests;
