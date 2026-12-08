use super::*;
use crate::brief::{Brief, words_for};

const DAY: u64 = 86_400_000;
const NOW: u64 = 1_800_000_000_000;

fn bank() -> (tempfile::TempDir, Bank) {
    let dir = tempfile::tempdir().unwrap();
    let bank = Bank::open(&dir.path().join("knowledge.db"), u64::MAX, NOW).unwrap();
    (dir, bank)
}

fn video(bank: &Bank, n: usize, own: bool) -> i64 {
    let v = Video { ident: format!("v{n}"), name: format!("Valorant {n}.mp4"), game: "Valorant".into(), own };
    bank.video(&v, NOW).unwrap()
}

fn fact<'a>(kind: &'a str, key: &'a str) -> Fact<'a> {
    Fact { subject: "game:valorant", kind, key, value: "{}" }
}

fn evidence(bank: &Bank) -> i64 {
    bank.db.query_row("SELECT count(*) FROM evidence", [], |r| r.get(0)).unwrap()
}

fn keys(s: &[Strong]) -> Vec<&str> {
    s.iter().map(|s| s.key.as_str()).collect()
}

#[test]
fn the_same_evidence_twice_adds_nothing() {
    let (_d, b) = bank();
    let v = video(&b, 1, true);
    assert!(b.add(Some(v), fact("voice-line", "a b c"), 1_000, How::Own, NOW).unwrap());
    assert!(!b.add(Some(v), fact("voice-line", "a b c"), 1_000, How::Own, NOW + DAY).unwrap());
    assert_eq!(evidence(&b), 1);
    let last: i64 = b.db.query_row("SELECT last_ms FROM facts", [], |r| r.get(0)).unwrap();
    assert_eq!(last as u64, NOW, "nothing new: not seen again");
    assert!(b.add(None, fact("video-kind", "fps"), 0, How::Fix, NOW).unwrap());
    assert!(!b.add(None, fact("video-kind", "fps"), 0, How::Fix, NOW).unwrap(), "also without a video");
}

#[test]
fn a_fact_needs_strength_from_two_videos() {
    let (_d, b) = bank();
    let (v1, v2, v3) = (video(&b, 1, true), video(&b, 2, true), video(&b, 3, true));
    let f = fact("caption-word", "Jett");
    b.add(Some(v1), f, 0, How::Kept, NOW).unwrap();
    b.add(Some(v1), f, 9_000, How::Kept, NOW).unwrap();
    assert!(b.strong("game:valorant", "caption-word", NOW).is_empty(), "6 from one video");
    b.add(Some(v2), f, 0, How::Own, NOW).unwrap();
    let s = b.strong("game:valorant", "caption-word", NOW);
    assert_eq!((s[0].strength, s[0].videos), (7.0, 2));
    let g = fact("caption-word", "Sova");
    b.add(Some(v1), g, 0, How::Own, NOW).unwrap();
    b.add(Some(v2), g, 0, How::Own, NOW).unwrap();
    assert_eq!(keys(&b.strong("game:valorant", "caption-word", NOW)), ["Jett"], "2 from two videos: too weak");
    b.add(Some(v3), g, 0, How::Own, NOW).unwrap();
    assert_eq!(keys(&b.strong("game:valorant", "caption-word", NOW)), ["Jett", "Sova"], "strongest first");
    // Exactly the minimum still steers a day and 89 days later, not past 90; the stronger one does.
    assert_eq!(keys(&b.strong("game:valorant", "caption-word", NOW + DAY)), ["Jett", "Sova"]);
    assert_eq!(keys(&b.strong("game:valorant", "caption-word", NOW + 89 * DAY)), ["Jett", "Sova"]);
    assert_eq!(keys(&b.strong("game:valorant", "caption-word", NOW + 91 * DAY)), ["Jett"]);
    assert!(b.strong("game:other", "caption-word", NOW).is_empty(), "another game knows nothing");
}

#[test]
fn weights_are_five_three_one_and_a_half() {
    assert_eq!([How::Fix, How::Kept, How::Own, How::Inspiration].map(How::weight), [5.0, 3.0, 1.0, 0.5]);
    assert_eq!(How::of(false, How::Fix), How::Inspiration, "someone else's video is inspiration");
    assert_eq!(How::of(true, How::Kept), How::Kept);
    for h in [How::Fix, How::Kept, How::Own, How::Inspiration] {
        assert_eq!(How::from_tag(h.tag()), Some(h));
    }
}

#[test]
fn strength_halves_every_90_days_unseen() {
    assert_eq!(fade(NOW, NOW), 1.0);
    assert!((fade(NOW + 90 * DAY, NOW) - 0.5).abs() < 1e-12);
    assert!((fade(NOW + 180 * DAY, NOW) - 0.25).abs() < 1e-12);
    assert_eq!(fade(NOW, NOW + DAY), 1.0, "a clock set back doesn't strengthen");
    let (_d, b) = bank();
    let f = fact("caption-word", "Jett");
    for n in 0..8 {
        b.add(Some(video(&b, n, true)), f, 0, How::Own, NOW).unwrap();
    }
    assert_eq!(b.strong("game:valorant", "caption-word", NOW)[0].strength, 8.0);
    assert!((b.strong("game:valorant", "caption-word", NOW + 90 * DAY)[0].strength - 4.0).abs() < 1e-9);
    assert!(b.strong("game:valorant", "caption-word", NOW + 271 * DAY).is_empty(), "faded under the minimum");
    b.add(Some(video(&b, 9, true)), f, 0, How::Own, NOW + 271 * DAY).unwrap();
    assert_eq!(b.strong("game:valorant", "caption-word", NOW + 271 * DAY)[0].strength, 9.0, "seen again: whole");
}

#[test]
fn on_a_conflict_the_stronger_wins_and_the_newer_on_a_tie() {
    let (_d, b) = bank();
    let (v1, v2) = (video(&b, 1, true), video(&b, 2, true));
    for (key, at) in [("bold", NOW), ("clean", NOW + 1)] {
        b.add(Some(v1), fact("caption-style", key), 0, How::Kept, at).unwrap();
        b.add(Some(v2), fact("caption-style", key), 0, How::Kept, at).unwrap();
    }
    assert_eq!(b.strongest("game:valorant", "caption-style", NOW + 1).unwrap().key, "clean", "a tie: the newer");
    b.add(Some(video(&b, 3, true)), fact("caption-style", "bold"), 0, How::Own, NOW + 2).unwrap();
    assert_eq!(b.strongest("game:valorant", "caption-style", NOW + 2).unwrap().key, "bold", "the stronger");
}

#[test]
fn inspiration_never_overrides_the_users_own_videos() {
    let (_d, b) = bank();
    let others: Vec<i64> = (0..8).map(|n| video(&b, 10 + n, false)).collect();
    for v in &others {
        b.add(Some(*v), fact("caption-style", "karaoke"), 0, How::of(false, How::Fix), NOW).unwrap();
    }
    assert_eq!(b.strongest("game:valorant", "caption-style", NOW).unwrap().strength, 4.0, "8 × 0.5");
    let (v1, v2) = (video(&b, 1, true), video(&b, 2, true));
    b.add(Some(v1), fact("caption-style", "bold"), 0, How::Kept, NOW).unwrap();
    b.add(Some(v2), fact("caption-style", "bold"), 0, How::Own, NOW).unwrap();
    assert_eq!(keys(&b.strong("game:valorant", "caption-style", NOW)), ["bold"], "own facts of this kind: only those");
    b.add(Some(v1), fact("caption-style", "karaoke"), 5, How::Own, NOW).unwrap();
    let s = b.strong("game:valorant", "caption-style", NOW);
    assert_eq!(keys(&s), ["bold"], "inspiration doesn't add to the user's own");
}

#[test]
fn this_was_wrong_stops_a_fact_at_once() {
    let (_d, b) = bank();
    let f = fact("voice-line", "get out of my way");
    for n in 0..5 {
        b.add(Some(video(&b, n, true)), f, n as u64 * 1_000, How::Own, NOW).unwrap();
    }
    let id = b.strong("game:valorant", "voice-line", NOW)[0].id;
    b.wrong(id, NOW).unwrap();
    assert!(b.strong("game:valorant", "voice-line", NOW).is_empty());
    b.add(Some(video(&b, 9, true)), f, 0, How::Fix, NOW).unwrap();
    assert!(b.strong("game:valorant", "voice-line", NOW).is_empty(), "stays stopped");
    b.add(None, fact("video-kind", "fps"), 0, How::Fix, NOW).unwrap();
    b.add(None, fact("video-kind", "action"), 0, How::Fix, NOW + 1).unwrap();
    let (latest, key) = b.latest("game:valorant", "video-kind").unwrap();
    assert_eq!(key, "action", "the last choice, whatever its strength");
    b.wrong(latest, NOW).unwrap();
    assert_eq!(b.latest("game:valorant", "video-kind").unwrap().1, "fps");
}

#[test]
fn forgetting_a_video_removes_its_evidence_and_facts_left_with_none() {
    let (_d, b) = bank();
    let (v1, v2) = (video(&b, 1, true), video(&b, 2, true));
    b.add(Some(v1), fact("caption-word", "Jett"), 0, How::Own, NOW).unwrap();
    b.add(Some(v2), fact("caption-word", "Jett"), 0, How::Own, NOW).unwrap();
    b.add(Some(v1), fact("caption-word", "Sova"), 0, How::Own, NOW).unwrap();
    b.note_fixes(v1, "sheet", Fixes { unticks: 2, ..Fixes::default() }, NOW).unwrap();
    b.forget_video(v1).unwrap();
    assert_eq!(evidence(&b), 1);
    let facts: Vec<String> =
        b.db.prepare("SELECT key FROM facts")
            .unwrap()
            .query_map([], |r| r.get(0))
            .unwrap()
            .map(Result::unwrap)
            .collect();
    assert_eq!(facts, ["Jett"]);
    assert!(b.fixes().is_empty(), "its sheets' fixes go too");
}

#[test]
fn fixes_are_counted_per_sheet() {
    let (_d, b) = bank();
    let v = video(&b, 1, true);
    b.note_fixes(v, "sheet", Fixes { unticks: 1, edges: 2, titles: 1, captions: 0 }, NOW).unwrap();
    b.note_crop_move(v, "sheet", NOW + 1).unwrap();
    b.note_fixes(v, "sheet", Fixes { unticks: 1, edges: 3, titles: 1, captions: 0 }, NOW + 2).unwrap();
    b.note_crop_move(v, "manual", NOW + 3).unwrap();
    assert_eq!(b.fixes(), [(NOW + 2, 6), (NOW + 3, 1)], "counted again on each save, crop moves kept");
}

/// A tiny random source, so the sequences below are the same on every run.
struct Rng(u64);
impl Rng {
    fn next(&mut self, n: u64) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0 % n
    }
}

#[test]
fn any_adds_and_forgets_leave_no_orphans_and_merging_ignores_order() {
    for seed in 1..40u64 {
        let (_d, b) = bank();
        let mut rng = Rng(seed.wrapping_mul(0x9e37_79b9_7f4a_7c15));
        let mut adds: Vec<(i64, &str, u64, How)> = Vec::new();
        for _ in 0..60 {
            let v = video(&b, rng.next(6) as usize, rng.next(4) != 0);
            if rng.next(10) == 0 {
                b.forget_video(v).unwrap();
                adds.retain(|(x, ..)| *x != v);
                continue;
            }
            let key = ["a b c", "d e f", "g h i"][rng.next(3) as usize];
            let how = [How::Fix, How::Kept, How::Own, How::Inspiration][rng.next(4) as usize];
            let at = rng.next(3) * 1_000;
            b.add(Some(v), fact("voice-line", key), at, how, NOW).unwrap();
            adds.push((v, key, at, how));
        }
        let orphans: i64 = b
            .db
            .query_row(
                "SELECT (SELECT count(*) FROM evidence e WHERE NOT EXISTS (SELECT 1 FROM facts f WHERE f.id = e.fact_id))
                      + (SELECT count(*) FROM evidence e WHERE e.video_id IS NOT NULL AND NOT EXISTS (SELECT 1 FROM videos v WHERE v.id = e.video_id))
                      + (SELECT count(*) FROM facts f WHERE NOT EXISTS (SELECT 1 FROM evidence e WHERE e.fact_id = f.id))",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(orphans, 0, "seed {seed}");
        // The same evidence added in reverse order into a new bank: the same strong facts.
        let (_d2, again) = bank();
        let names: Vec<(i64, String)> =
            b.db.prepare("SELECT id, ident FROM videos")
                .unwrap()
                .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))
                .unwrap()
                .map(Result::unwrap)
                .collect();
        for (v, key, at, how) in adds.iter().rev() {
            let ident = &names.iter().find(|(id, _)| id == v).unwrap().1;
            let own = b.db.query_row("SELECT own FROM videos WHERE id = ?1", [v], |r| r.get(0)).unwrap();
            let v2 = again
                .video(&Video { ident: ident.clone(), name: String::new(), game: String::new(), own }, NOW)
                .unwrap();
            again.add(Some(v2), fact("voice-line", key), *at, *how, NOW).unwrap();
        }
        let strong = |b: &Bank| -> Vec<(String, f64, usize)> {
            b.strong("game:valorant", "voice-line", NOW).into_iter().map(|s| (s.key, s.strength, s.videos)).collect()
        };
        let mut x = strong(&b);
        let mut y = strong(&again);
        x.sort_by(|a, b| a.0.cmp(&b.0));
        y.sort_by(|a, b| a.0.cmp(&b.0));
        assert_eq!(x, y, "seed {seed}");
        assert!(evidence(&b) >= 0);
    }
}

#[test]
fn an_empty_bank_gives_an_empty_brief() {
    let (_d, b) = bank();
    let brief = Brief::of(&b, "Valorant", NOW);
    assert!(brief.is_empty() && brief.lines().is_empty() && brief.name_list().is_empty());
    assert_eq!(brief.note(400), (String::new(), vec![]));
    assert_eq!(brief.note(0).0, "");
}

#[test]
fn the_note_fits_each_models_room_strongest_first() {
    assert_eq!(words_for(None), 400, "online: at most 400 words");
    assert_eq!(words_for(Some(8_192)), 124);
    assert_eq!(words_for(Some(16_384)), 248, "qwen3:4b at 16k: about 250 words");
    assert_eq!(words_for(Some(32_768)), 400);
    assert_eq!(words_for(Some(0)), 0);
    let (_d, b) = bank();
    let vids: Vec<i64> = (0..4).map(|n| video(&b, n, true)).collect();
    for i in 0..300u64 {
        let line = format!("line number {i} here");
        for (k, v) in vids.iter().enumerate().take(3 + (i % 2) as usize) {
            b.add(Some(*v), fact("voice-line", &line), k as u64 * 5_000, How::Own, NOW).unwrap();
        }
        b.add(Some(vids[0]), fact("caption-word", &format!("Name{i}")), 0, How::Own, NOW).unwrap();
        b.add(Some(vids[1]), fact("caption-word", &format!("Name{i}")), 0, How::Fix, NOW).unwrap();
    }
    let brief = Brief::of(&b, "valorant", NOW);
    assert_eq!(brief.voice_lines.len(), 300);
    for limit in [0, words_for(Some(8_192)), words_for(Some(16_384)), words_for(None)] {
        let (note, used) = brief.note(limit);
        assert!(note.split_whitespace().count() <= limit, "{limit}: {}", note.split_whitespace().count());
        assert!(limit == 0 || note.split_whitespace().count() > limit - 10, "{limit}: as much as fits");
        assert_eq!(limit == 0, used.is_empty());
    }
    let (note, _) = brief.note(40);
    assert!(note.starts_with("Names often said in this game: Name"), "the strongest (fixed names) first: {note}");
}

#[test]
fn a_voice_line_needs_three_videos_at_different_times() {
    let (_d, b) = bank();
    let f = fact("voice-line", "spike planted");
    for n in 0..3 {
        b.add(Some(video(&b, n, true)), f, 60_000, How::Own, NOW).unwrap();
    }
    assert!(Brief::of(&b, "Valorant", NOW).voice_lines.is_empty(), "the same second each time: one recording copied");
    b.add(Some(video(&b, 0, true)), f, 120_000, How::Own, NOW).unwrap();
    assert_eq!(Brief::of(&b, "Valorant", NOW).lines(), ["spike planted"]);
    let g = fact("voice-line", "two videos only");
    b.add(Some(video(&b, 0, true)), g, 1_000, How::Fix, NOW).unwrap();
    b.add(Some(video(&b, 1, true)), g, 2_000, How::Fix, NOW).unwrap();
    assert_eq!(Brief::of(&b, "Valorant", NOW).lines(), ["spike planted"]);
}

/// A bank at schema `version`: the first `version` migrations, as an older Backsight left it.
fn at_version(path: &Path, version: usize) {
    let db = Connection::open(path).unwrap();
    for (n, step) in MIGRATIONS.iter().take(version).enumerate() {
        db.execute_batch(step).unwrap();
        db.pragma_update(None, "user_version", n as i64 + 1).unwrap();
    }
    if version > 0 {
        db.execute("INSERT INTO meta (key, value) VALUES ('mark', 'kept')", []).unwrap();
        db.execute("INSERT INTO videos (ident, name, game, own, added_ms) VALUES ('old', 'Dota 2 2026-11-01 10.00.00.mkv', 'Dota 2', 1, 5)", [])
            .unwrap();
    }
}

#[test]
fn a_bank_from_every_earlier_version_opens_and_is_upgraded() {
    assert_eq!(MIGRATIONS.len() as i64, VERSION);
    for version in 0..=VERSION as usize {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("knowledge.db");
        at_version(&path, version);
        let b = Bank::open(&path, u64::MAX, NOW).unwrap();
        let now: i64 = b.db.pragma_query_value(None, "user_version", |r| r.get(0)).unwrap();
        assert_eq!(now, VERSION, "from {version}");
        let mode: String = b.db.pragma_query_value(None, "journal_mode", |r| r.get(0)).unwrap();
        assert_eq!(mode, "wal");
        if version > 0 {
            assert_eq!(b.meta("mark").as_deref(), Some("kept"), "from {version}: kept its data");
            assert_eq!(b.games(), ["Dota 2"], "from {version}: its videos kept");
            assert!(b.learn_list().unwrap().is_empty(), "from {version}: seen videos aren't listed on the Learn page");
        }
        let bak = with_suffix(&path, ".bak");
        // Before upgrading, or the weekly copy of one never copied; a new bank has nothing to copy.
        assert_eq!(bak.exists(), version > 0, "from {version}");
        if version > 0 {
            let copy = Connection::open(&bak).unwrap();
            let v: i64 = copy.pragma_query_value(None, "user_version", |r| r.get(0)).unwrap();
            assert_eq!(v, version as i64, "the copy is the bank before the upgrade");
        }
        b.add(Some(video(&b, 1, true)), fact("caption-word", "Jett"), 0, How::Own, NOW).unwrap();
    }
}

#[test]
fn a_damaged_bank_is_set_aside_and_a_newer_one_left_alone() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("knowledge.db");
    fs::write(&path, b"not a database at all, just some bytes that are long enough to look like one").unwrap();
    fs::write(with_suffix(&path, ".damaged"), b"an older damaged one").unwrap();
    fs::write(with_suffix(&path, ".bak"), b"the last good copy").unwrap();
    let b = Bank::open(&path, u64::MAX, NOW).unwrap();
    // The good copy goes with the damaged file, so the new bank's weekly copy can't replace it.
    assert_eq!(fs::read(with_suffix(&path, ".damaged.2.bak")).unwrap(), b"the last good copy");
    assert!(!with_suffix(&path, ".bak").exists());
    assert_eq!(fs::read(with_suffix(&path, ".damaged")).unwrap(), b"an older damaged one", "never written over");
    assert!(fs::read(with_suffix(&path, ".damaged.2")).unwrap().starts_with(b"not a database"));
    b.add(Some(video(&b, 1, true)), fact("caption-word", "Jett"), 0, How::Own, NOW).unwrap();
    drop(b);

    let newer = dir.path().join("newer.db");
    let db = Connection::open(&newer).unwrap();
    db.pragma_update(None, "user_version", VERSION + 1).unwrap();
    // A table this SQLite can't parse (as a newer Backsight's might be): still newer, not damaged.
    db.execute_batch(
        "CREATE TABLE t (a); PRAGMA writable_schema = ON;
         UPDATE sqlite_master SET sql = 'CREATE TABLE t (a) A_FUTURE_CLAUSE' WHERE name = 't';",
    )
    .unwrap();
    drop(db);
    let before = fs::read(&newer).unwrap();
    assert!(matches!(Bank::open(&newer, u64::MAX, NOW), Err(Unavailable::Newer(v)) if v == VERSION + 1));
    assert_eq!(fs::read(&newer).unwrap(), before, "left as it was");
    assert!(!with_suffix(&newer, ".damaged").exists() && !with_suffix(&newer, ".bak").exists());
    assert!(Bank::open_existing(&dir.path().join("missing.db"), NOW).is_none(), "never made for reading");
    assert!(!dir.path().join("missing.db").exists());
}

#[test]
fn a_copy_is_kept_once_a_week() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("knowledge.db");
    let bak = with_suffix(&path, ".bak");
    let b = Bank::open(&path, u64::MAX, NOW).unwrap();
    b.add(Some(video(&b, 1, true)), fact("caption-word", "Jett"), 0, How::Own, NOW).unwrap();
    drop(b);
    assert!(!bak.exists(), "a new bank: nothing to copy");
    drop(Bank::open(&path, u64::MAX, NOW + 6 * DAY).unwrap());
    assert!(!bak.exists());
    drop(Bank::open_light(&path, NOW + 8 * DAY).unwrap());
    assert!(!bak.exists(), "a light open leaves the copy to the background jobs");
    drop(Bank::open(&path, u64::MAX, NOW + 7 * DAY).unwrap());
    let copy = Connection::open(&bak).unwrap();
    let n: i64 = copy.query_row("SELECT count(*) FROM evidence", [], |r| r.get(0)).unwrap();
    assert_eq!(n, 1, "the copy holds the bank");
    assert!(!with_suffix(&path, &format!(".bak.{}.part", std::process::id())).exists());
}

#[test]
fn the_size_cap_drops_one_off_evidence_oldest_first_and_never_a_choice() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("knowledge.db");
    let b = Bank::open(&path, u64::MAX, NOW).unwrap();
    let (v, w) = (video(&b, 1, true), video(&b, 2, true));
    // Older than everything else: a choice, and a line two videos said.
    b.add(None, fact("video-kind", "talking"), 0, How::Fix, NOW - 10).unwrap();
    for video in [v, w] {
        b.add(Some(video), fact("voice-line", "spike planted"), 0, How::Own, NOW - 5).unwrap();
    }
    for i in 0..3_000u64 {
        b.add(Some(v), fact("voice-line", &format!("phrase {i} with some words in it")), i, How::Own, NOW + i).unwrap();
    }
    drop(b);
    let b = Bank::open(&path, 150_000, NOW).unwrap();
    let left = evidence(&b) - 3;
    assert!(left > 0 && left < 3_000, "{left}");
    let oldest: i64 =
        b.db.query_row("SELECT min(seen_ms) FROM evidence WHERE seen_ms >= ?1", [NOW as i64], |r| r.get(0)).unwrap();
    assert_eq!(oldest as u64, NOW + 3_000 - left as u64, "the newest are kept");
    let kept: i64 =
        b.db.query_row("SELECT count(*) FROM evidence WHERE seen_ms < ?1", [NOW as i64], |r| r.get(0)).unwrap();
    assert_eq!(kept, 3, "the choice and the line two videos said stay");
    let orphans: i64 =
        b.db.query_row(
            "SELECT count(*) FROM facts f WHERE NOT EXISTS (SELECT 1 FROM evidence e WHERE e.fact_id = f.id)",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(orphans, 0);
}

#[test]
fn a_moved_file_is_the_same_video_and_an_edited_one_is_not() {
    let dir = tempfile::tempdir().unwrap();
    let a = dir.path().join("a.mp4");
    let mut bytes: Vec<u8> = (0..3_000_000u32).map(|i| (i % 251) as u8).collect();
    fs::write(&a, &bytes).unwrap();
    let id = ident(&a).unwrap();
    let b = dir.path().join("renamed.mp4");
    fs::rename(&a, &b).unwrap();
    assert_eq!(ident(&b).unwrap(), id, "moved or renamed");
    // Same size and modified time, only the end differs: the hash tells them apart.
    let modified = fs::metadata(&b).unwrap().modified().unwrap();
    bytes[2_999_000] ^= 1;
    fs::write(&b, &bytes).unwrap();
    File::options().write(true).open(&b).unwrap().set_modified(modified).unwrap();
    assert_eq!(fs::metadata(&b).unwrap().modified().unwrap(), modified);
    assert_ne!(ident(&b).unwrap(), id, "its end changed");
    let small = dir.path().join("small.mp4");
    fs::write(&small, b"tiny").unwrap();
    assert!(ident(&small).unwrap().starts_with("4-"));
    fs::write(&small, b"").unwrap();
    assert!(ident(&small).unwrap().starts_with("0-"));
}

use std::fs::File;

#[test]
fn a_video_under_two_mib_is_known_by_its_tail_too() {
    let dir = tempfile::tempdir().unwrap();
    let p = dir.path().join("mid.mp4");
    let mut bytes: Vec<u8> = (0..1_500_000u32).map(|i| (i % 249) as u8).collect();
    fs::write(&p, &bytes).unwrap();
    let id = ident(&p).unwrap();
    let modified = fs::metadata(&p).unwrap().modified().unwrap();
    bytes[1_400_000] ^= 1;
    fs::write(&p, &bytes).unwrap();
    File::options().write(true).open(&p).unwrap().set_modified(modified).unwrap();
    assert_ne!(ident(&p).unwrap(), id, "past the first MiB");
}

#[test]
fn small_helpers_say_what_they_should() {
    // FNV-1a of "a": stable across versions, so a game's overlay file keeps its name.
    assert_eq!(short_hash("a"), "af63dc4c8601ec8c");
    assert_ne!(short_hash("game:valorant"), short_hash("game:dota 2"));
    assert_eq!(cap_bytes(&backsight_config::Settings::default()), 200_000_000, "content/default-settings.json");
}

#[test]
fn a_folder_in_the_banks_place_is_never_set_aside() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("knowledge.db");
    fs::create_dir(&path).unwrap();
    assert!(Bank::open(&path, u64::MAX, NOW).is_err());
    assert!(path.is_dir() && !with_suffix(&path, ".damaged").exists(), "not a damaged file: left alone");
    let file = dir.path().join("k.db");
    drop(Bank::open(&file, u64::MAX, NOW).unwrap());
    assert!(Bank::open_existing(&file, NOW).is_some(), "an existing bank opens for reading");
}

#[test]
fn wrong_only_for_a_fact_there_and_choosing_again_undoes_it() {
    let (_dir, b) = bank();
    assert!(!b.wrong(12345, NOW).unwrap(), "no such fact");
    for n in 0..2 {
        let v = video(&b, n, true);
        b.add(Some(v), fact("caption-word", "Jett"), 0, How::Fix, NOW).unwrap();
    }
    let jett = b.strongest("game:valorant", "caption-word", NOW).unwrap();
    assert!(b.wrong(jett.id, NOW).unwrap());
    assert!(b.strongest("game:valorant", "caption-word", NOW).is_none(), "stops at once");
    b.unwrong("game:valorant", "caption-word", "Jett").unwrap();
    assert!(b.strongest("game:valorant", "caption-word", NOW).is_some(), "chosen again: it steers again");
}

#[test]
fn copies_left_by_a_killed_process_are_swept_once_old() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("knowledge.db");
    let (old, young) = (with_suffix(&path, ".bak.111.part"), with_suffix(&path, ".bak.222.part"));
    for p in [&old, &young] {
        fs::write(p, b"half a copy").unwrap();
    }
    let two_hours_ago = std::time::SystemTime::now() - std::time::Duration::from_secs(7200);
    fs::File::options().write(true).open(&old).unwrap().set_modified(two_hours_ago).unwrap();
    sweep_parts(&path);
    assert!(!old.exists(), "a killed copy's leftover goes");
    assert!(young.exists(), "one being made now stays");
}
